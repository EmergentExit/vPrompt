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

/// True when `url` points at this machine (localhost, 127.0.0.0/8, ::1).
pub fn is_loopback_url(url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)) else {
        return false;
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => bare.eq_ignore_ascii_case("localhost"),
    }
}

/// HTTP client builder for `url`: remote hosts go through the system proxy
/// (Windows/macOS settings or HTTP(S)_PROXY); this machine is reached directly,
/// because macOS proxy settings carry no bypass list for local servers.
pub fn client_builder(url: &str) -> reqwest::ClientBuilder {
    let b = reqwest::Client::builder();
    if is_loopback_url(url) { b.no_proxy() } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_is_reached_directly() {
        for u in ["http://127.0.0.1:8080/v1", "http://localhost:9/x", "http://[::1]:5/", "http://127.4.3.2/", "http://LOCALHOST/"] {
            assert!(is_loopback_url(u), "{u}");
        }
        for u in ["https://api.openai.com/v1", "https://huggingface.co/a", "http://localhost.example.com/", "not a url"] {
            assert!(!is_loopback_url(u), "{u}");
        }
    }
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
