//! OpenAI `/v1/audio/transcriptions` client.

use std::fmt;

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use serde_json::Value;

use super::{ClientError, Result, check_status, net_err};

const MAX_HOTWORDS: usize = 60;

#[async_trait]
pub trait Asr: Send + Sync {
    async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> Result<String>;
}

pub struct OpenAiAsr {
    base_url: String,
    api_key: String,
    model: String,
}

impl OpenAiAsr {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), api_key: api_key.into(), model: model.into() }
    }
}

impl fmt::Debug for OpenAiAsr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiAsr")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

#[async_trait]
impl Asr for OpenAiAsr {
    async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> Result<String> {
        let prompt = hotwords.iter().take(MAX_HOTWORDS).cloned().collect::<Vec<_>>().join(", ");
        let file = Part::bytes(wav.to_vec())
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| ClientError(e.to_string()))?;
        let mut form = Form::new().text("model", self.model.clone()).part("file", file);
        if !prompt.is_empty() {
            form = form.text("prompt", prompt);
        }
        let client = super::client_builder(&self.base_url)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| net_err(e, &self.api_key))?;
        let url = format!("{}/v1/audio/transcriptions", self.base_url.trim_end_matches('/'));
        let resp = client
            .post(url)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| net_err(e, &self.api_key))?;
        let resp = check_status(resp, &self.api_key).await?;
        let v: Value = resp.json().await.map_err(|e| net_err(e, &self.api_key))?;
        Ok(v["text"].as_str().unwrap_or("").trim().to_string())
    }
}
