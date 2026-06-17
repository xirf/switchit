//! OpenAI-compatible pass-through provider.
//!
//! Used for any upstream that already speaks the OpenAI chat completions API
//! (e.g. New API, LiteLLM, OpenRouter, local Ollama with OpenAI compat mode).
//!
//! Unlike the Gemini provider, there is NO protocol translation here.
//! We forward the request body verbatim and pipe the response straight back.

use anyhow::{anyhow, Result};
use bytes::Bytes;
use futures_util::{stream::BoxStream, StreamExt};
use switchit_common::{
    config::ProviderConfig,
    types::{ChatCompletionRequest, ChatCompletionResponse},
};

// ─── Non-streaming ────────────────────────────────────────────────────────────

pub async fn chat(
    client: &reqwest::Client,
    req: &ChatCompletionRequest,
    cfg: &ProviderConfig,
    target_model: &str,
) -> Result<ChatCompletionResponse> {
    let base = cfg.base_url.trim_end_matches('/');
    let url = if base.ends_with("/v1") {
        format!("{}/chat/completions", base)
    } else {
        format!("{}/v1/chat/completions", base)
    };

    // Clone the request and override the model name with the upstream model
    let mut upstream_req = req.clone();
    upstream_req.model = target_model.to_string();

    let mut req_builder = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", cfg.api_key))
        .header("Content-Type", "application/json");

    if let Some(ref custom_headers) = cfg.headers {
        for (key, val) in custom_headers {
            req_builder = req_builder.header(key, val);
        }
    }

    let response = req_builder
        .json(&upstream_req)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let err_body = response.text().await.unwrap_or_default();
        return Err(anyhow!("Upstream {} — {}", status, err_body));
    }

    let resp: ChatCompletionResponse = response
        .json()
        .await
        .map_err(|e| anyhow!("Failed to parse upstream response: {}", e))?;
    Ok(resp)
}

// ─── Streaming ────────────────────────────────────────────────────────────────

/// Pipe SSE chunks from the upstream straight to the client.
/// No parsing or re-serialization — pure byte-level forwarding for zero overhead.
pub fn stream_chat(
    client: reqwest::Client,
    mut req: ChatCompletionRequest,
    cfg: ProviderConfig,
    target_model: String,
) -> BoxStream<'static, anyhow::Result<Bytes>> {
    req.model = target_model;

    Box::pin(async_stream::stream! {
        let base = cfg.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1") {
            format!("{}/chat/completions", base)
        } else {
            format!("{}/v1/chat/completions", base)
        };

        let mut req_builder = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", cfg.api_key))
            .header("Content-Type", "application/json");

        if let Some(ref custom_headers) = cfg.headers {
            for (key, val) in custom_headers {
                req_builder = req_builder.header(key, val);
            }
        }

        let response = match req_builder
            .json(&req)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                yield Err(anyhow!("Upstream request failed: {}", e));
                return;
            }
        };

        let status = response.status();
        if !status.is_success() {
            let err = response.text().await.unwrap_or_default();
            yield Err(anyhow!("Upstream {} — {}", status, err));
            return;
        }

        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => yield Ok(bytes),
                Err(e) => {
                    yield Err(anyhow!("Stream read error: {}", e));
                    return;
                }
            }
        }
    })
}
