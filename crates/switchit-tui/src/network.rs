use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use switchit_common::ctl::{CtlMessage, CtlResponse, Stats};
use switchit_common::types::{RequestLogEntry, UsageStats};
use crate::chat::{ChatMessage, ChatEvent};

// ── Control-socket helpers ────────────────────────────────────────────────────

pub async fn query_daemon(
    addr: SocketAddr,
    stream_opt: &mut Option<TcpStream>,
) -> Result<(Stats, UsageStats, Vec<RequestLogEntry>), Box<dyn std::error::Error>> {
    if stream_opt.is_none() {
        let stream = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(addr)).await??;
        *stream_opt = Some(stream);
    }

    let stream = stream_opt.as_mut().unwrap();

    // 1. Get stats
    let stats = send_msg(stream, &CtlMessage::GetStats).await?;
    let stats = match stats {
        CtlResponse::Stats(s) => s,
        _ => return Err("Unexpected response to GetStats".into()),
    };

    // 2. Get usage
    let usage = send_msg(stream, &CtlMessage::GetUsage).await?;
    let usage = match usage {
        CtlResponse::Usage(u) => u,
        _ => return Err("Unexpected response to GetUsage".into()),
    };

    // 3. Get logs
    let logs = send_msg(stream, &CtlMessage::GetLogs).await?;
    let logs = match logs {
        CtlResponse::Logs { entries } => entries,
        _ => return Err("Unexpected response to GetLogs".into()),
    };

    Ok((stats, usage, logs))
}

pub async fn send_msg(
    stream: &mut TcpStream,
    msg: &CtlMessage,
) -> Result<CtlResponse, Box<dyn std::error::Error>> {
    let mut payload = serde_json::to_string(msg)?;
    payload.push('\n');

    stream.write_all(payload.as_bytes()).await?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;

    let resp: CtlResponse = serde_json::from_str(&line)?;
    Ok(resp)
}

// ── HTTP API helpers ──────────────────────────────────────────────────────────

/// Fetch the list of model aliases from the gateway's `/v1/models` endpoint.
/// `known_aliases` is the set of alias names from the local config — we use it
/// to filter out the well-known built-in Gemini models the daemon always appends.
pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    auth_key: Option<&str>,
    _known_aliases: &[String],
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url);
    if let Some(key) = auth_key {
        req = req.bearer_auth(key);
    }

    let resp = req.send().await?;
    if !resp.status().is_success() {
        return Err(format!("GET /v1/models returned {}", resp.status()).into());
    }

    #[derive(serde::Deserialize)]
    struct ModelEntry { id: String }
    #[derive(serde::Deserialize)]
    struct ModelList { data: Vec<ModelEntry> }

    let list: ModelList = resp.json().await?;

    let known_gemini = [
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-2.0-flash",
        "gemini-2.0-flash-lite",
        "gemini-1.5-pro",
        "gemini-1.5-flash",
    ];

    // Filter out only the well-known Gemini models, leaving all configured aliases
    let aliases: Vec<String> = list.data
        .into_iter()
        .map(|m| m.id)
        .filter(|id| !known_gemini.contains(&id.as_str()))
        .collect();

    Ok(aliases)
}

/// Send a single chat-completion request to the gateway for `model`.
/// The full `history` (user + assistant turns) is forwarded as the message list,
/// with `user_prompt` appended as the final user turn.
///
/// Returns the assistant's reply text on HTTP 200, or `Err` on any failure.
#[allow(dead_code)]
pub async fn chat_once(
    client: &reqwest::Client,
    base_url: &str,
    auth_key: Option<&str>,
    model: &str,
    history: &[ChatMessage],
    user_prompt: &str,
) -> Result<String, String> {
    use crate::chat::SenderRole;

    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));

    // Build the messages array from history + new user turn.
    #[derive(serde::Serialize)]
    struct Msg<'a> { role: &'a str, content: &'a str }

    let mut messages: Vec<Msg> = history
        .iter()
        .filter_map(|m| match &m.role {
            SenderRole::User => Some(Msg { role: "user", content: &m.content }),
            SenderRole::Assistant { .. } => Some(Msg { role: "assistant", content: &m.content }),
            SenderRole::System => None, // TUI system notices are not sent upstream
        })
        .collect();
    messages.push(Msg { role: "user", content: user_prompt });

    #[derive(serde::Serialize)]
    struct Body<'a> {
        model: &'a str,
        messages: Vec<Msg<'a>>,
    }

    let body = Body { model, messages };

    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(60))
        .json(&body);
    if let Some(key) = auth_key {
        req = req.bearer_auth(key);
    }

    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();

    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {} — {}", status, text));
    }

    #[derive(serde::Deserialize)]
    struct Delta { content: Option<String> }
    #[derive(serde::Deserialize)]
    struct Choice { message: Delta }
    #[derive(serde::Deserialize)]
    struct Completion { choices: Vec<Choice> }

    let completion: Completion = resp.json().await.map_err(|e| e.to_string())?;

    let text = completion
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .unwrap_or_default();

    Ok(text)
}

/// Send a streaming chat-completion request to the gateway for `model`.
/// Streams each text chunk back to the main thread via the channel in real-time.
///
/// Returns the full concatenated assistant response text on success.
pub async fn chat_stream_once(
    client: &reqwest::Client,
    base_url: &str,
    auth_key: Option<&str>,
    model: &str,
    history: &[ChatMessage],
    user_prompt: &str,
    tx: &tokio::sync::mpsc::UnboundedSender<ChatEvent>,
) -> Result<String, String> {
    use futures_util::StreamExt;
    use crate::chat::SenderRole;

    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));

    // Build the messages array from history + new user turn.
    #[derive(serde::Serialize)]
    struct Msg<'a> { role: &'a str, content: &'a str }

    let mut messages: Vec<Msg> = history
        .iter()
        .filter_map(|m| match &m.role {
            SenderRole::User => Some(Msg { role: "user", content: &m.content }),
            SenderRole::Assistant { .. } => Some(Msg { role: "assistant", content: &m.content }),
            SenderRole::System => None,
        })
        .collect();
    messages.push(Msg { role: "user", content: user_prompt });

    #[derive(serde::Serialize)]
    struct Body<'a> {
        model: &'a str,
        messages: Vec<Msg<'a>>,
        stream: bool,
    }

    let body = Body { model, messages, stream: true };

    let mut req = client
        .post(&url)
        .timeout(Duration::from_secs(60))
        .json(&body);
    if let Some(key) = auth_key {
        req = req.bearer_auth(key);
    }

    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();

    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {} — {}", status, text));
    }

    let mut stream = resp.bytes_stream();
    let mut full_response = String::new();
    let mut buffer = Vec::new();

    while let Some(chunk_result) = stream.next().await {
        let chunk = chunk_result.map_err(|e| e.to_string())?;
        buffer.extend_from_slice(&chunk);

        // Process any complete lines in the buffer
        while let Some(newline_idx) = buffer.iter().position(|&b| b == b'\n') {
            let line_bytes = buffer.drain(..=newline_idx).collect::<Vec<u8>>();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            if trimmed.starts_with("data:") {
                let data_part = trimmed["data:".len()..].trim();
                if data_part == "[DONE]" {
                    break;
                }

                #[derive(serde::Deserialize)]
                struct Delta { content: Option<String> }
                #[derive(serde::Deserialize)]
                struct Choice { delta: Delta }
                #[derive(serde::Deserialize)]
                struct CompletionChunk { choices: Vec<Choice> }

                if let Ok(parsed) = serde_json::from_str::<CompletionChunk>(data_part) {
                    if let Some(choice) = parsed.choices.first() {
                        if let Some(content) = &choice.delta.content {
                            full_response.push_str(content);
                            let _ = tx.send(ChatEvent::Chunk {
                                content: content.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(full_response)
}
