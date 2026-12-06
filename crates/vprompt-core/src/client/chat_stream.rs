//! Streaming chat clients (OpenAI and llama-server) yielding content deltas.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::{self, BoxStream, StreamExt};
use serde_json::{Value, json};

use super::sse::SseParser;
use super::{ClientError, Result, check_status, net_err};
use crate::prompt::struct_prompt::ChatMessage;

const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Before the first body chunk: a local server on a slow CPU sends nothing while it
/// reads the prompt (~12 s for the cleanup prompt on a CPU-only Mac VM). The
/// pipeline's overall LLM deadline still bounds the wait.
const FIRST_CHUNK_TIMEOUT: Duration = Duration::from_secs(45);

/// How long to wait for the next body chunk: longer until the first one arrives.
fn chunk_timeout(seen_data: bool) -> Duration {
    if seen_data { IDLE_TIMEOUT } else { FIRST_CHUNK_TIMEOUT }
}

#[async_trait]
pub trait ChatStream: Send + Sync {
    /// `text_chars` is the length of the source text; it sizes the output token cap.
    async fn stream(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        text_chars: usize,
    ) -> Result<BoxStream<'static, Result<String>>>;
}

/// Output token cap. The reply carries clean + structured + quoted `refs` (verbatim agent/terminal
/// lines), so it needs room beyond the transcript length: a floor of 1024, 3 tokens per transcript
/// char, plus up to 2000 for quoted context (the prompt size, capped, stands in for how much there is to quote).
pub fn token_cap(text_chars: usize, messages: &[ChatMessage]) -> usize {
    let ctx: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    1024.max(3 * text_chars) + ctx.min(2000)
}

fn messages_json(messages: &[ChatMessage]) -> Value {
    Value::Array(messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect())
}

pub struct OpenAiChat {
    base_url: String,
    api_key: String,
    model: String,
    reasoning_effort: String,
}

impl OpenAiChat {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        reasoning_effort: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            reasoning_effort: reasoning_effort.into(),
        }
    }
}

impl fmt::Debug for OpenAiChat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiChat")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

#[async_trait]
impl ChatStream for OpenAiChat {
    async fn stream(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        text_chars: usize,
    ) -> Result<BoxStream<'static, Result<String>>> {
        let body = json!({
            "model": self.model,
            "messages": messages_json(messages),
            "reasoning_effort": self.reasoning_effort,
            "response_format": {"type": "json_schema",
                "json_schema": {"name": "voice_prompt", "strict": true, "schema": schema}},
            "max_completion_tokens": token_cap(text_chars, messages),
            "stream": true,
        });
        post_stream(&self.base_url, &self.api_key, &body).await
    }
}

#[derive(Debug, Clone)]
pub struct LlamaChat {
    base_url: String,
}

impl LlamaChat {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self { base_url: base_url.into() }
    }
}

#[async_trait]
impl ChatStream for LlamaChat {
    async fn stream(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        text_chars: usize,
    ) -> Result<BoxStream<'static, Result<String>>> {
        let body = json!({
            "messages": messages_json(messages),
            "response_format": {"type": "json_object", "schema": crate::prompt::schema::bound_refs(schema)},
            "temperature": 0,
            "max_tokens": token_cap(text_chars, messages),
            "chat_template_kwargs": {"enable_thinking": false},
            "stream": true,
        });
        post_stream(&self.base_url, "", &body).await
    }
}

struct State {
    bytes: BoxStream<'static, reqwest::Result<bytes::Bytes>>,
    parser: SseParser,
    pending: VecDeque<String>,
    done: bool,
    /// True once any body chunk arrived (see `chunk_timeout`).
    seen_data: bool,
    key: String,
}

/// POST `body`; an empty `key` sends no Authorization header.
async fn post_stream(base_url: &str, key: &str, body: &Value) -> Result<BoxStream<'static, Result<String>>> {
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let client = super::client_builder(&url).build().map_err(|e| net_err(e, key))?;
    let mut req = client.post(url).json(body);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    // 20 s until the response headers (first byte) arrive.
    let resp = tokio::time::timeout(FIRST_BYTE_TIMEOUT, req.send())
        .await
        .map_err(|_| ClientError("timed out waiting for first byte".into()))?
        .map_err(|e| net_err(e, key))?;
    let resp = check_status(resp, key).await?;
    let st = State {
        bytes: resp.bytes_stream().boxed(),
        parser: SseParser::new(),
        pending: VecDeque::new(),
        done: false,
        seen_data: false,
        key: key.to_string(),
    };
    let s = stream::unfold(st, |mut st| async move {
        loop {
            if st.done {
                return None;
            }
            while let Some(data) = st.pending.pop_front() {
                if data.trim() == "[DONE]" {
                    return None;
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
                if v["choices"][0]["finish_reason"].as_str() == Some("length") {
                    // Output hit the token cap: surface it so callers can tell truncation from other failures.
                    st.done = true;
                    return Some((Err(ClientError("output truncated (finish_reason=length)".into())), st));
                }
                if let Some(d) = v["choices"][0]["delta"]["content"].as_str() {
                    if !d.is_empty() {
                        return Some((Ok(d.to_string()), st));
                    }
                }
            }
            match tokio::time::timeout(chunk_timeout(st.seen_data), st.bytes.next()).await {
                Err(_) => {
                    st.done = true;
                    return Some((Err(ClientError("stream idle timeout".into())), st));
                }
                Ok(None) => return None,
                Ok(Some(Err(e))) => {
                    st.done = true;
                    let err = net_err(e, &st.key);
                    return Some((Err(err), st));
                }
                Ok(Some(Ok(chunk))) => {
                    st.seen_data = true;
                    st.pending.extend(st.parser.push(&chunk));
                }
            }
        }
    });
    Ok(s.boxed())
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn waits_longer_for_the_first_chunk_than_between_chunks() {
        // A CPU-only machine reads a ~1400-token prompt for ~12 s before the first
        // byte of the SSE body; that must not count as a stalled stream.
        assert!(chunk_timeout(false) >= Duration::from_secs(30));
        assert_eq!(chunk_timeout(true), IDLE_TIMEOUT);
        assert!(chunk_timeout(false) > chunk_timeout(true));
    }
}
