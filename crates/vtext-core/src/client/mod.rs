//! HTTP clients for ASR and chat backends.

pub mod chat_stream;
pub mod llama_asr;
pub mod openai_asr;
pub mod sse;

use std::fmt;

/// Client error. The message never contains an API key (see `redact_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError(pub String);

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClientError {}

pub type Result<T> = std::result::Result<T, ClientError>;

/// Remove the API key from text that may echo it (server error bodies).
pub(crate) fn redact_key(text: &str, key: &str) -> String {
    if key.is_empty() { text.to_string() } else { text.replace(key, "***") }
}

/// Convert a transport error to `ClientError` without URLs.
pub(crate) fn net_err(e: reqwest::Error, key: &str) -> ClientError {
    ClientError(redact_key(&format!("request failed: {}", e.without_url()), key))
}

/// Turn a non-success response into an error carrying status and (redacted) body.
pub(crate) async fn check_status(resp: reqwest::Response, key: &str) -> Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let body: String = body.chars().take(1000).collect();
    Err(ClientError(format!("HTTP {}: {}", status.as_u16(), redact_key(&body, key))))
}
