use std::sync::Arc;

use axum::{
    body::Body,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use futures_util::stream::Stream;
use futures_util::StreamExt;
use switchit_common::types::{
    ErrorDetail, ErrorResponse, ModelInfo, ModelListResponse,
    ChatCompletionRequest,
};

use crate::{middleware::auth::ValidatedKey, providers, AppState};

// ── POST /v1/chat/completions ─────────────────────────────────────────────────

pub async fn chat_completions(
    State(state): State<Arc<AppState>>,
    _key: ValidatedKey,
    Json(req): Json<ChatCompletionRequest>,
) -> Response {
    // Increment request counter
    {
        let mut stats = state.stats.lock().await;
        stats.total_requests += 1;
    }

    // Check budget limit before processing
    if let Err(budget_err) = state.storage.check_budget().await {
        return error_response(
            StatusCode::TOO_MANY_REQUESTS,
            budget_err,
            "budget_limit_exceeded",
        );
    }

    // Resolve model → provider name + upstream model name
    let (provider_name, target_model, providers) = {
        let cfg = state.config.read().await;
        let (pname, tmodel) = cfg.resolve_model(&req.model);
        let pname = pname.to_string();
        let tmodel = tmodel.to_string();

        let providers = cfg.providers_by_name(&pname);
        if providers.is_empty() {
            return error_response(
                StatusCode::BAD_GATEWAY,
                format!("No enabled providers found for '{}'", pname),
                "provider_error",
            );
        }
        (pname, tmodel, providers)
    };

    let max_retries = {
        state.config.read().await.limits.max_retries
    };

    if req.is_stream() {
        // ── Streaming path (uses highest priority provider) ──────────────────
        let start_time = std::time::Instant::now();
        let prompt_char_count: usize = req.messages.iter().map(|m| m.content.as_ref().map(|c| c.as_text()).unwrap_or_default().len()).sum();
        let prompt_tokens = (prompt_char_count as f32 / 3.8).ceil() as u32;

        let provider_cfg = providers[0].clone();
        match providers::chat_stream(
            &state.http_client,
            req,
            provider_cfg,
            &provider_name,
            &target_model,
        ) {
            Ok(stream) => {
                // Map anyhow::Error → std::io::Error so Body::from_stream accepts it
                let mapped = stream.map(|r| {
                    r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
                });

                // Wrap in LoggedStream to record stats & budget usage asynchronously
                let logged = LoggedStream {
                    inner: mapped,
                    storage: state.storage.clone(),
                    model: target_model.clone(),
                    provider: provider_name.clone(),
                    prompt_tokens,
                    completion_chars: 0,
                    start_time,
                    logged: false,
                };

                let body = Body::from_stream(logged);
                Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .header("cache-control", "no-cache")
                    .header("x-accel-buffering", "no") // disable Nginx buffering
                    .body(body)
                    .unwrap()
            }
            Err(e) => {
                state.stats.lock().await.error_count += 1;
                // Log failed stream connection
                let latency = start_time.elapsed().as_millis() as u64;
                let storage = state.storage.clone();
                let model = target_model.clone();
                let provider = provider_name.clone();
                let err_msg = e.to_string();
                tokio::spawn(async move {
                    storage.record_request(
                        &model,
                        &provider,
                        Some(prompt_tokens),
                        Some(0),
                        latency,
                        502,
                        Some(err_msg),
                    ).await;
                });

                error_response(StatusCode::BAD_GATEWAY, e.to_string(), "provider_error")
            }
        }
    } else {
        // ── Non-streaming path with bounded retry and priority failover ──────
        let mut last_err = String::from("Unknown error");

        for (p_idx, provider_cfg) in providers.iter().enumerate() {
            tracing::info!(
                provider = %provider_name,
                priority = provider_cfg.priority,
                base_url = %provider_cfg.base_url,
                "Trying provider candidate {}/{}",
                p_idx + 1,
                providers.len()
            );

            for attempt in 0..=max_retries {
                let start_time = std::time::Instant::now();
                if attempt > 0 {
                    let delay = std::time::Duration::from_millis(200 * (1u64 << (attempt - 1)));
                    tracing::warn!(
                        attempt,
                        provider = %provider_name,
                        "Retrying current candidate after {}ms",
                        delay.as_millis()
                    );
                    tokio::time::sleep(delay).await;
                }

                match providers::chat(
                    &state.http_client,
                    &req,
                    provider_cfg,
                    &provider_name,
                    &target_model,
                )
                .await
                {
                    Ok(resp) => {
                        // Log successful request completion asynchronously
                        let latency = start_time.elapsed().as_millis() as u64;
                        let p_tokens = resp.usage.as_ref().map(|u| u.prompt_tokens);
                        let c_tokens = resp.usage.as_ref().map(|u| u.completion_tokens);
                        let storage = state.storage.clone();
                        let model = target_model.clone();
                        let provider = provider_name.clone();
                        tokio::spawn(async move {
                            storage.record_request(
                                &model,
                                &provider,
                                p_tokens,
                                c_tokens,
                                latency,
                                200,
                                None,
                            ).await;
                        });
                        return Json(resp).into_response();
                    }
                    Err(e) => {
                        last_err = e.to_string();
                        tracing::error!(
                            attempt,
                            provider = %provider_name,
                            error = %last_err,
                            "Provider request failed"
                        );

                        let is_non_retryable = last_err.contains("429") || last_err.contains("401") || last_err.contains("403") || last_err.contains("400");
                        if attempt == max_retries || is_non_retryable {
                            // Log the final failure
                            let latency = start_time.elapsed().as_millis() as u64;
                            let prompt_char_count: usize = req.messages.iter().map(|m| m.content.as_ref().map(|c| c.as_text()).unwrap_or_default().len()).sum();
                            let prompt_tokens = (prompt_char_count as f32 / 3.8).ceil() as u32;
                            let storage = state.storage.clone();
                            let model = target_model.clone();
                            let provider = provider_name.clone();
                            let status_code = if last_err.contains("429") { 429 } else if last_err.contains("401") { 401 } else if last_err.contains("403") { 403 } else if last_err.contains("400") { 400 } else { 502 };
                            let err_msg = last_err.clone();
                            tokio::spawn(async move {
                                storage.record_request(
                                    &model,
                                    &provider,
                                    Some(prompt_tokens),
                                    Some(0),
                                    latency,
                                    status_code,
                                    Some(err_msg),
                                ).await;
                            });
                        }

                        // If it is a rate limit or credential/bad-request error, fail over to the next candidate immediately without retries
                        if is_non_retryable {
                            tracing::warn!(
                                provider = %provider_name,
                                "Non-retryable status code detected. Failing over to next provider candidate."
                            );
                            break;
                        }
                    }
                }
            }
        }

        state.stats.lock().await.error_count += 1;
        error_response(StatusCode::BAD_GATEWAY, last_err, "provider_error")
    }
}

// ── GET /v1/models ────────────────────────────────────────────────────────────

pub async fn list_models(
    State(state): State<Arc<AppState>>,
    _key: ValidatedKey,
) -> Json<ModelListResponse> {
    let cfg = state.config.read().await;

    // Configured aliases first
    let mut models: Vec<ModelInfo> = cfg
        .models
        .iter()
        .map(|m| ModelInfo {
            id: m.alias.clone(),
            object: "model".to_string(),
            created: 0,
            owned_by: m.target_provider.clone(),
        })
        .collect();

    // Well-known Gemini models (only added if not already listed)
    let known_gemini = [
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-2.0-flash",
        "gemini-2.0-flash-lite",
        "gemini-1.5-pro",
        "gemini-1.5-flash",
    ];
    for id in known_gemini {
        if !models.iter().any(|m| m.id == id) {
            models.push(ModelInfo {
                id: id.to_string(),
                object: "model".to_string(),
                created: 0,
                owned_by: "google".to_string(),
            });
        }
    }

    Json(ModelListResponse {
        object: "list".to_string(),
        data: models,
    })
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn error_response(status: StatusCode, message: String, error_type: &str) -> Response {
    (
        status,
        Json(ErrorResponse {
            error: ErrorDetail {
                message,
                error_type: error_type.to_string(),
                code: None,
            },
        }),
    )
        .into_response()
}

// ── LoggedStream wrapper and helpers ──────────────────────────────────────────

struct LoggedStream<S> {
    inner: S,
    storage: Arc<crate::storage::StorageManager>,
    model: String,
    provider: String,
    prompt_tokens: u32,
    completion_chars: usize,
    start_time: std::time::Instant,
    logged: bool,
}

impl<S> Stream for LoggedStream<S>
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Unpin,
{
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let this = &mut *self;
        match std::pin::Pin::new(&mut this.inner).poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(bytes))) => {
                this.completion_chars += estimate_delta_chars(&bytes);
                std::task::Poll::Ready(Some(Ok(bytes)))
            }
            std::task::Poll::Ready(Some(Err(e))) => {
                if !this.logged {
                    this.logged = true;
                    let latency = this.start_time.elapsed().as_millis() as u64;
                    let comp_tokens = (this.completion_chars as f32 / 3.8).ceil() as u32;
                    let storage = this.storage.clone();
                    let model = this.model.clone();
                    let provider = this.provider.clone();
                    let prompt_t = this.prompt_tokens;
                    let err_msg = e.to_string();
                    tokio::spawn(async move {
                        storage.record_request(
                            &model,
                            &provider,
                            Some(prompt_t),
                            Some(comp_tokens),
                            latency,
                            502,
                            Some(err_msg),
                        ).await;
                    });
                }
                std::task::Poll::Ready(Some(Err(e)))
            }
            std::task::Poll::Ready(None) => {
                if !this.logged {
                    this.logged = true;
                    let latency = this.start_time.elapsed().as_millis() as u64;
                    let comp_tokens = (this.completion_chars as f32 / 3.8).ceil() as u32;
                    let storage = this.storage.clone();
                    let model = this.model.clone();
                    let provider = this.provider.clone();
                    let prompt_t = this.prompt_tokens;
                    tokio::spawn(async move {
                        storage.record_request(
                            &model,
                            &provider,
                            Some(prompt_t),
                            Some(comp_tokens),
                            latency,
                            200,
                            None,
                        ).await;
                    });
                }
                std::task::Poll::Ready(None)
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

impl<S> Drop for LoggedStream<S> {
    fn drop(&mut self) {
        if !self.logged {
            self.logged = true;
            let latency = self.start_time.elapsed().as_millis() as u64;
            let comp_tokens = (self.completion_chars as f32 / 3.8).ceil() as u32;
            let storage = self.storage.clone();
            let model = self.model.clone();
            let provider = self.provider.clone();
            let prompt_t = self.prompt_tokens;
            tokio::spawn(async move {
                storage.record_request(
                    &model,
                    &provider,
                    Some(prompt_t),
                    Some(comp_tokens),
                    latency,
                    499, // Client Closed Request
                    Some("Client disconnected".to_string()),
                ).await;
            });
        }
    }
}

fn estimate_delta_chars(chunk: &[u8]) -> usize {
    if let Some(pos) = chunk.windows(11).position(|w| w == b"\"content\":\"") {
        let start = pos + 11;
        let mut end = start;
        let mut escaped = false;
        while end < chunk.len() {
            if escaped {
                escaped = false;
            } else if chunk[end] == b'\\' {
                escaped = true;
            } else if chunk[end] == b'"' {
                break;
            }
            end += 1;
        }
        if end > start {
            if let Ok(s) = std::str::from_utf8(&chunk[start..end]) {
                return s.len();
            }
        }
    }
    0
}
