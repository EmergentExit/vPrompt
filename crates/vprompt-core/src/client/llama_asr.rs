//! llama-server (Qwen3-ASR) client; mirrors `local_asr/llamacpp_asr.py`.

use std::sync::OnceLock;

use async_trait::async_trait;
use base64::Engine;
use regex::Regex;
use serde_json::{Value, json};

use super::openai_asr::Asr;
use super::{Result, check_status, net_err};

#[derive(Debug, Clone)]
pub struct LlamaAsr {
    base_url: String,
}

impl LlamaAsr {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self { base_url: base_url.into() }
    }
}

/// `language Chinese<asr_text>你好` -> `你好`.
pub fn strip_asr_prefix(raw: &str) -> String {
    const TAG: &str = "<asr_text>";
    if let Some((_, rest)) = raw.split_once(TAG) {
        return rest.trim().to_string();
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^\s*language\s+[A-Za-z]+\s*(<asr_text>)?").unwrap());
    re.replace(raw, "").trim().to_string()
}

#[async_trait]
impl Asr for LlamaAsr {
    async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> Result<String> {
        // The system message is always sent, even when empty (as the Python client does).
        let body = json!({
            "messages": [
                {"role": "system", "content": hotwords.join(", ")},
                {"role": "user", "content": [{"type": "input_audio", "input_audio": {
                    "data": base64::engine::general_purpose::STANDARD.encode(wav),
                    "format": "wav"}}]},
            ],
            "temperature": 0,
            "max_tokens": 512,
        });
        let client = super::client_builder(&self.base_url)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| net_err(e, ""))?;
        let url = format!("{}/v1/chat/completions", self.base_url.trim_end_matches('/'));
        let resp = client.post(url).json(&body).send().await.map_err(|e| net_err(e, ""))?;
        let resp = check_status(resp, "").await?;
        let v: Value = resp.json().await.map_err(|e| net_err(e, ""))?;
        let raw = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
        Ok(strip_asr_prefix(raw))
    }
}
