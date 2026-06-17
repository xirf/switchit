//! Gemini provider adapter.
//!
//! Translates OpenAI-compatible requests → Gemini REST API and maps responses
//! back to OpenAI format (both non-streaming and SSE streaming).
//!
//! Reference:
//!   https://ai.google.dev/api/generate-content
//!   new-api: relay/channel/gemini/relay-gemini.go

use anyhow::{anyhow, Result};
use bytes::Bytes;
use futures_util::{stream::BoxStream, StreamExt};
use serde::{Deserialize, Serialize};
use switchit_common::{
    config::ProviderConfig,
    types::{
        ChatCompletionRequest, ChatCompletionResponse, Choice, DeltaMessage, Message,
        MessageContent, Role, StreamChunk, StreamChoice, Usage,
    },
};

// ─── Gemini wire types ────────────────────────────────────────────────────────

#[derive(Serialize)]
struct GeminiRequest {
    contents: Vec<GeminiContent>,
    #[serde(rename = "systemInstruction", skip_serializing_if = "Option::is_none")]
    system_instruction: Option<GeminiSystemInstruction>,
    #[serde(rename = "generationConfig", skip_serializing_if = "Option::is_none")]
    generation_config: Option<GeminiGenerationConfig>,
    /// Disable all safety filters — mirrors new-api's approach since Gemini
    /// defaults are overly restrictive for a developer-facing gateway.
    #[serde(rename = "safetySettings")]
    safety_settings: Vec<GeminiSafetySetting>,
}

#[derive(Serialize, Deserialize, Clone)]
struct GeminiContent {
    role: String,
    parts: Vec<GeminiPart>,
}

#[derive(Serialize)]
struct GeminiSystemInstruction {
    parts: Vec<GeminiPart>,
}

#[derive(Serialize, Deserialize, Clone)]
struct GeminiPart {
    text: String,
}

#[derive(Serialize)]
struct GeminiGenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(rename = "topP", skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(rename = "stopSequences", skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
}

#[derive(Serialize, Clone)]
struct GeminiSafetySetting {
    category: &'static str,
    threshold: &'static str,
}

#[derive(Deserialize)]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    #[serde(rename = "usageMetadata")]
    usage_metadata: Option<GeminiUsageMetadata>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    content: GeminiContent,
    #[serde(rename = "finishReason")]
    finish_reason: Option<String>,
    #[serde(default)]
    index: u32,
}

#[derive(Deserialize, Default)]
struct GeminiUsageMetadata {
    #[serde(rename = "promptTokenCount", default)]
    prompt_token_count: u32,
    #[serde(rename = "candidatesTokenCount", default)]
    candidates_token_count: u32,
    #[serde(rename = "totalTokenCount", default)]
    total_token_count: u32,
}

// Safety categories set to BLOCK_NONE so the gateway does not add extra
// filtering on top of whatever the calling application already enforces.
const SAFETY_SETTINGS: &[GeminiSafetySetting] = &[
    GeminiSafetySetting {
        category: "HARM_CATEGORY_HARASSMENT",
        threshold: "BLOCK_NONE",
    },
    GeminiSafetySetting {
        category: "HARM_CATEGORY_HATE_SPEECH",
        threshold: "BLOCK_NONE",
    },
    GeminiSafetySetting {
        category: "HARM_CATEGORY_SEXUALLY_EXPLICIT",
        threshold: "BLOCK_NONE",
    },
    GeminiSafetySetting {
        category: "HARM_CATEGORY_DANGEROUS_CONTENT",
        threshold: "BLOCK_NONE",
    },
    GeminiSafetySetting {
        category: "HARM_CATEGORY_CIVIC_INTEGRITY",
        threshold: "BLOCK_NONE",
    },
];

// ─── Translation ──────────────────────────────────────────────────────────────

/// Build a Gemini request body from an OpenAI request.
///
/// Key mapping (mirrors CovertOpenAI2Gemini in relay-gemini.go):
///   - `system` role   → `systemInstruction`
///   - `assistant` role → Gemini `"model"` role
///   - `max_tokens`    → `generationConfig.maxOutputTokens`
///   - `stop`          → `generationConfig.stopSequences` (≤ 5 sequences)
fn build_gemini_request(req: &ChatCompletionRequest) -> GeminiRequest {
    let mut system_parts: Vec<String> = Vec::new();
    let mut contents: Vec<GeminiContent> = Vec::new();

    for msg in &req.messages {
        let text = msg.content.as_ref().map(|c| c.as_text()).unwrap_or_default();
        match msg.role {
            Role::System => {
                system_parts.push(text);
            }
            Role::User => {
                contents.push(GeminiContent {
                    role: "user".to_string(),
                    parts: vec![GeminiPart { text }],
                });
            }
            Role::Assistant => {
                contents.push(GeminiContent {
                    role: "model".to_string(),
                    parts: vec![GeminiPart { text }],
                });
            }
        }
    }

    let system_instruction = if system_parts.is_empty() {
        None
    } else {
        Some(GeminiSystemInstruction {
            parts: vec![GeminiPart {
                text: system_parts.join("\n"),
            }],
        })
    };

    let stop_sequences = req.stop.as_ref().and_then(|s| {
        let mut seqs: Vec<String> = if let Some(arr) = s.as_array() {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        } else if let Some(s) = s.as_str() {
            vec![s.to_string()]
        } else {
            return None;
        };
        seqs.truncate(5); // Gemini max is 5 stop sequences
        if seqs.is_empty() { None } else { Some(seqs) }
    });

    let generation_config =
        if req.temperature.is_some() || req.max_tokens.is_some() || req.top_p.is_some() || stop_sequences.is_some() {
            Some(GeminiGenerationConfig {
                temperature: req.temperature,
                max_output_tokens: req.max_tokens,
                top_p: req.top_p,
                stop_sequences,
            })
        } else {
            None
        };

    GeminiRequest {
        contents,
        system_instruction,
        generation_config,
        safety_settings: SAFETY_SETTINGS.to_vec(),
    }
}

/// Map a Gemini `finishReason` string to an OpenAI `finish_reason`.
fn map_finish_reason(reason: &str) -> &'static str {
    match reason {
        "STOP" => "stop",
        "MAX_TOKENS" => "length",
        "SAFETY" => "content_filter",
        _ => "stop",
    }
}

// ─── Non-streaming ────────────────────────────────────────────────────────────

pub async fn chat(
    client: &reqwest::Client,
    req: &ChatCompletionRequest,
    cfg: &ProviderConfig,
    target_model: &str,
) -> Result<ChatCompletionResponse> {
    let url = format!(
        "{}/v1beta/models/{}:generateContent",
        cfg.base_url.trim_end_matches('/'),
        target_model
    );

    let body = build_gemini_request(req);

    let response = client
        .post(&url)
        .header("x-goog-api-key", &cfg.api_key)
        .json(&body)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let err_body = response.text().await.unwrap_or_default();
        return Err(anyhow!("Gemini {} — {}", status, err_body));
    }

    let gemini: GeminiResponse = response.json().await?;
    gemini_to_openai(gemini, &req.model)
}

fn gemini_to_openai(resp: GeminiResponse, req_model: &str) -> Result<ChatCompletionResponse> {
    let choices = resp
        .candidates
        .into_iter()
        .map(|c| {
            let text: String = c.content.parts.into_iter().map(|p| p.text).collect();
            let finish_reason = c
                .finish_reason
                .as_deref()
                .map(map_finish_reason)
                .map(String::from);
            Choice {
                index: c.index,
                message: Message {
                    role: Role::Assistant,
                    content: Some(MessageContent::Text(text)),
                },
                finish_reason,
            }
        })
        .collect();

    let usage = resp.usage_metadata.map(|u| Usage {
        prompt_tokens: u.prompt_token_count,
        completion_tokens: u.candidates_token_count,
        total_tokens: u.total_token_count,
    });

    Ok(ChatCompletionResponse {
        id: request_id(),
        object: "chat.completion".to_string(),
        created: unix_now(),
        model: req_model.to_string(),
        choices,
        usage,
    })
}

// ─── Streaming ────────────────────────────────────────────────────────────────

/// Returns a `'static` byte stream of OpenAI-format SSE lines.
///
/// Gemini streaming endpoint sends one complete JSON object per SSE event.
/// We translate each chunk to the OpenAI delta format and append `data: [DONE]`
/// at stream end (Gemini does NOT send `[DONE]`).
pub fn stream_chat(
    client: reqwest::Client,
    req: ChatCompletionRequest,
    cfg: ProviderConfig,
    target_model: String,
) -> BoxStream<'static, anyhow::Result<Bytes>> {
    let req_id = request_id();
    let req_model = req.model.clone();

    Box::pin(async_stream::stream! {
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            cfg.base_url.trim_end_matches('/'),
            target_model
        );

        let body = build_gemini_request(&req);

        let response = match client
            .post(&url)
            .header("x-goog-api-key", &cfg.api_key)
            .json(&body)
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
            yield Err(anyhow!("Gemini {} — {}", status, err));
            return;
        }

        let mut byte_stream = response.bytes_stream();
        let mut line_buf = String::new();
        let mut first_chunk = true;
        let created = unix_now();

        while let Some(chunk) = byte_stream.next().await {
            match chunk {
                Err(e) => {
                    yield Err(anyhow!("Stream read error: {}", e));
                    return;
                }
                Ok(bytes) => {
                    let text = match std::str::from_utf8(&bytes) {
                        Ok(t) => t,
                        Err(_) => {
                            yield Err(anyhow!("Invalid UTF-8 in stream"));
                            return;
                        }
                    };
                    line_buf.push_str(text);

                    // Process every complete line in the buffer.
                    loop {
                        match line_buf.find('\n') {
                            None => break,
                            Some(pos) => {
                                let line = line_buf[..pos]
                                    .trim_end_matches('\r')
                                    .to_string();
                                line_buf = line_buf[pos + 1..].to_string();

                                let data = match line.strip_prefix("data: ") {
                                    Some(d) => d.trim(),
                                    None => continue, // skip non-data lines
                                };

                                if data.is_empty() {
                                    continue;
                                }

                                let gemini_chunk: GeminiResponse =
                                    match serde_json::from_str(data) {
                                        Ok(c) => c,
                                        Err(e) => {
                                            tracing::warn!(
                                                "Failed to parse Gemini SSE chunk: {} — {:?}",
                                                e, data
                                            );
                                            continue;
                                        }
                                    };

                                for candidate in gemini_chunk.candidates {
                                    let text: String = candidate
                                        .content
                                        .parts
                                        .iter()
                                        .map(|p| p.text.as_str())
                                        .collect();

                                    let finish_reason = candidate
                                        .finish_reason
                                        .as_deref()
                                        .map(map_finish_reason)
                                        .map(String::from);

                                    // First chunk carries the assistant role marker.
                                    let delta = if first_chunk {
                                        first_chunk = false;
                                        DeltaMessage {
                                            role: Some(Role::Assistant),
                                            content: if text.is_empty() {
                                                None
                                            } else {
                                                Some(text)
                                            },
                                        }
                                    } else {
                                        DeltaMessage {
                                            role: None,
                                            content: if text.is_empty() {
                                                None
                                            } else {
                                                Some(text)
                                            },
                                        }
                                    };

                                    let chunk = StreamChunk {
                                        id: req_id.clone(),
                                        object: "chat.completion.chunk".to_string(),
                                        created,
                                        model: req_model.clone(),
                                        choices: vec![StreamChoice {
                                            index: candidate.index,
                                            delta,
                                            finish_reason,
                                        }],
                                    };

                                    match serde_json::to_string(&chunk) {
                                        Ok(json) => {
                                            yield Ok(Bytes::from(format!("data: {}\n\n", json)));
                                        }
                                        Err(e) => {
                                            yield Err(anyhow!("Serialisation error: {}", e));
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Gemini does not send [DONE]; we add it ourselves.
        yield Ok(Bytes::from_static(b"data: [DONE]\n\n"));
    })
}

// ─── Helpers ──────────────────────────────────────────────────────────────────

fn request_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    format!("chatcmpl-{:08x}", nanos)
}

fn unix_now() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
