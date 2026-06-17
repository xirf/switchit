use anyhow::Result;
use bytes::Bytes;
use futures_util::stream::BoxStream;
use switchit_common::{
    config::ProviderConfig,
    types::{ChatCompletionRequest, ChatCompletionResponse},
};

pub mod gemini;
pub mod openai;

/// Dispatch a non-streaming chat request to the correct provider.
pub async fn chat(
    client: &reqwest::Client,
    req: &ChatCompletionRequest,
    provider_cfg: &ProviderConfig,
    provider_name: &str,
    target_model: &str,
) -> Result<ChatCompletionResponse> {
    match provider_name {
        "gemini" => gemini::chat(client, req, provider_cfg, target_model).await,
        "openai" => openai::chat(client, req, provider_cfg, target_model).await,
        other => anyhow::bail!("Unknown provider: '{}'", other),
    }
}

/// Dispatch a streaming chat request and return a byte stream of SSE lines.
///
/// The stream items are `anyhow::Result<Bytes>` where each `Ok(bytes)` is
/// a complete SSE line (e.g. `"data: {...}\n\n"`).
pub fn chat_stream(
    client: &reqwest::Client,
    req: ChatCompletionRequest,
    provider_cfg: ProviderConfig,
    provider_name: &str,
    target_model: &str,
) -> Result<BoxStream<'static, anyhow::Result<Bytes>>> {
    match provider_name {
        "gemini" => Ok(gemini::stream_chat(
            client.clone(),
            req,
            provider_cfg,
            target_model.to_string(),
        )),
        "openai" => Ok(openai::stream_chat(
            client.clone(),
            req,
            provider_cfg,
            target_model.to_string(),
        )),
        other => anyhow::bail!("Unknown provider: '{}'", other),
    }
}
