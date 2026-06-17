use std::sync::Arc;

use axum::{
    extract::FromRequestParts,
    http::{request::Parts, StatusCode},
    Json,
};
use switchit_common::types::{ErrorDetail, ErrorResponse};

use crate::AppState;

/// Axum extractor that validates the `Authorization: Bearer <key>` header.
///
/// If `auth.keys` is empty in config, all requests are allowed
/// (local / trusted-network mode — useful during development).
pub struct ValidatedKey;

impl FromRequestParts<Arc<AppState>> for ValidatedKey {
    type Rejection = (StatusCode, Json<ErrorResponse>);

    fn from_request_parts<'life0, 'life1, 'async_trait>(
        parts: &'life0 mut Parts,
        state: &'life1 Arc<AppState>,
    ) -> ::core::pin::Pin<
        Box<
            dyn ::core::future::Future<Output = Result<Self, Self::Rejection>>
                + ::core::marker::Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let config = state.config.read().await;

            // No keys configured → open access (local / trusted-network mode)
            if config.auth.keys.is_empty() {
                return Ok(ValidatedKey);
            }

            // Standard Bearer token
            let provided = parts
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .map(str::to_string);

            // Also accept x-goog-api-key (Gemini native SDK) and x-api-key (Anthropic SDK)
            let provided = provided.or_else(|| {
                parts
                    .headers
                    .get("x-goog-api-key")
                    .or_else(|| parts.headers.get("x-api-key"))
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            });

            match provided {
                Some(key) if config.auth.keys.contains(&key) => Ok(ValidatedKey),
                _ => Err((
                    StatusCode::UNAUTHORIZED,
                    Json(ErrorResponse {
                        error: ErrorDetail {
                            message: "Invalid or missing API key".to_string(),
                            error_type: "authentication_error".to_string(),
                            code: Some("invalid_api_key".to_string()),
                        },
                    }),
                )),
            }
        })
    }
}
