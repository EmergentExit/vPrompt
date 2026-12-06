use futures::StreamExt;
use mockito::{Matcher, Server};
use serde_json::{Value, json};
use vprompt_core::client::chat_stream::{ChatStream, LlamaChat, OpenAiChat};
use vprompt_core::client::llama_asr::{LlamaAsr, strip_asr_prefix};
use vprompt_core::client::openai_asr::{Asr, OpenAiAsr};
use vprompt_core::client::sse::SseParser;
use vprompt_core::prompt::struct_prompt::ChatMessage;

fn msgs() -> Vec<ChatMessage> {
    vec![ChatMessage { role: "user".into(), content: "hi".into() }]
}

#[tokio::test]
async fn openai_asr_sends_prompt_and_model() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/audio/transcriptions")
        .match_header("authorization", "Bearer sk-secret")
        .match_body(Matcher::Regex("gpt-4o-transcribe".into()))
        .match_body(Matcher::Regex("Tauri, vPrompt".into()))
        .match_body(Matcher::Regex("filename=\"audio.wav\"".into()))
        .with_body(json!({"text": "hello"}).to_string())
        .create_async()
        .await;
    let asr = OpenAiAsr::new(s.url(), "sk-secret", "gpt-4o-transcribe");
    let out = asr.transcribe(b"RIFFfake", &["Tauri".into(), "vPrompt".into()]).await.unwrap();
    assert_eq!(out, "hello");
    m.assert_async().await;
}

#[tokio::test]
async fn openai_asr_limits_hotwords_to_60() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/audio/transcriptions")
        .match_body(Matcher::Regex("w59".into()))
        .match_request(|r| !String::from_utf8_lossy(r.body().unwrap()).contains("w60"))
        .with_body(json!({"text": "x"}).to_string())
        .create_async()
        .await;
    let words: Vec<String> = (0..100).map(|i| format!("w{i}")).collect();
    OpenAiAsr::new(s.url(), "k", "m").transcribe(b"RIFF", &words).await.unwrap();
    m.assert_async().await;
}

#[tokio::test]
async fn llama_asr_strips_prefix() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/chat/completions")
        .match_body(Matcher::PartialJson(json!({
            "messages": [
                {"role": "system", "content": "a, b"},
                {"role": "user", "content": [{"type": "input_audio",
                    "input_audio": {"data": "UklGRg==", "format": "wav"}}]}
            ],
            "temperature": 0, "max_tokens": 512
        })))
        .with_body(json!({"choices": [{"message": {"content": "language Chinese<asr_text>你好"}}]}).to_string())
        .create_async()
        .await;
    let out = LlamaAsr::new(s.url()).transcribe(b"RIFF", &["a".into(), "b".into()]).await.unwrap();
    assert_eq!(out, "你好");
    m.assert_async().await;
}

#[test]
fn strip_prefix_cases() {
    assert_eq!(strip_asr_prefix("language Chinese<asr_text> 你好 "), "你好");
    assert_eq!(strip_asr_prefix("Language English hello"), "hello");
    assert_eq!(strip_asr_prefix("plain text"), "plain text");
    assert_eq!(strip_asr_prefix("language None<asr_text>"), "");
}

fn sse_body() -> String {
    let c = |t: &str| format!("data: {}\n\n", json!({"choices": [{"delta": {"content": t}}]}));
    format!(
        "data: {}\n\n: ping\n\n{}{}{}data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"role": "assistant"}}]}),
        c("a"),
        c("b"),
        c("c"),
        json!({"choices": [], "usage": {"total_tokens": 3}}),
    )
}

#[tokio::test]
async fn sse_deltas_in_order() {
    let mut s = Server::new_async().await;
    s.mock("POST", "/v1/chat/completions").with_body(sse_body()).create_async().await;
    let chat = OpenAiChat::new(s.url(), "k", "gpt-5.4-mini", "none");
    let schema = vprompt_core::prompt::schema::struct_schema(true);
    let got: Vec<String> = chat
        .stream(&msgs(), &schema, 10)
        .await
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
        .await;
    assert_eq!(got, vec!["a", "b", "c"]);
}

#[test]
fn sse_parser_handles_splits_crlf_and_comments() {
    let mut p = SseParser::new();
    let mut out = vec![];
    for part in ["data: {\"x\"", ":1}\r\n\r\n: ping\r\n\r\ndata: [D", "ONE]\r\n\r\n"] {
        out.extend(p.push(part.as_bytes()));
    }
    assert_eq!(out, vec!["{\"x\":1}".to_string(), "[DONE]".to_string()]);
}

#[test]
fn sse_parser_multibyte_split() {
    let bytes = "data: 你好\n\n".as_bytes();
    let mut p = SseParser::new();
    let mut out = p.push(&bytes[..8]);
    out.extend(p.push(&bytes[8..]));
    assert_eq!(out, vec!["你好".to_string()]);
}

#[tokio::test]
async fn openai_chat_body_shape() {
    let mut s = Server::new_async().await;
    let schema = vprompt_core::prompt::schema::struct_schema(true);
    let m = s
        .mock("POST", "/v1/chat/completions")
        .match_body(Matcher::PartialJson(json!({
            "model": "gpt-5.4-mini",
            "reasoning_effort": "none",
            "stream": true,
            "max_completion_tokens": 1026,
            "messages": [{"role": "user", "content": "hi"}],
            "response_format": {"type": "json_schema",
                "json_schema": {"name": "voice_prompt", "strict": true, "schema": schema}}
        })))
        .match_request(|r| !String::from_utf8_lossy(r.body().unwrap()).contains("temperature"))
        .with_body("data: [DONE]\n\n")
        .create_async()
        .await;
    let chat = OpenAiChat::new(s.url(), "k", "gpt-5.4-mini", "none");
    let v: Vec<_> = chat.stream(&msgs(), &schema, 10).await.unwrap().collect().await;
    assert!(v.is_empty());
    m.assert_async().await;
}

#[tokio::test]
async fn openai_chat_token_cap_scales() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/chat/completions")
        .match_body(Matcher::PartialJson(json!({"max_completion_tokens": 1026})))
        .with_body("data: [DONE]\n\n")
        .create_async()
        .await;
    let chat = OpenAiChat::new(s.url(), "k", "m", "none");
    let _ = chat.stream(&msgs(), &Value::Null, 200).await.unwrap().count().await;
    m.assert_async().await;
}

#[tokio::test]
async fn http_error_is_err_with_status() {
    let mut s = Server::new_async().await;
    s.mock("POST", "/v1/chat/completions")
        .with_status(400)
        .with_body("{\"error\":\"bad schema sk-secret-key\"}")
        .create_async()
        .await;
    let chat = OpenAiChat::new(s.url(), "sk-secret-key", "m", "none");
    let err = match chat.stream(&msgs(), &Value::Null, 10).await {
        Ok(_) => panic!("expected error"),
        Err(e) => e,
    };
    let text = format!("{err} {err:?}");
    assert!(text.contains("400"), "{text}");
    assert!(text.contains("bad schema"), "{text}");
    assert!(!text.contains("sk-secret-key"), "{text}");
    assert!(!format!("{chat:?}").contains("sk-secret-key"));
    assert!(!format!("{:?}", OpenAiAsr::new("u", "sk-secret-key", "m")).contains("sk-secret-key"));
}

#[test]
fn token_cap_leaves_room_for_refs() {
    use vprompt_core::client::chat_stream::token_cap;
    let big = vec![ChatMessage { role: "user".into(), content: "x".repeat(5000) }];
    // Short utterance: floor of 1024 plus the capped context allowance.
    assert_eq!(token_cap(80, &big), 1024 + 2000);
    // Long utterance: 3 tokens per char dominates the floor.
    assert_eq!(token_cap(1000, &msgs()), 3000 + 2);
    assert!(token_cap(0, &[]) >= 1024);
}

#[test]
fn parse_struct_keeps_literal_think_tag_inside_a_ref() {
    use vprompt_core::check::output::parse_struct;
    let raw = r#"{"clean":"c","structured":"s","template":"t","refs":[{"source":"agent","text":"先去掉 `<think>`。"}]}"#;
    let p = parse_struct(raw).expect("valid JSON must parse");
    assert_eq!(p.refs.len(), 1);
    // Still tolerates a leading think block.
    assert!(parse_struct("<think>x</think>{\"clean\":\"c\",\"structured\":\"s\"}").is_ok());
}

/// The local model copies whole context blocks into refs (seconds of extra
/// output, or a runaway to the token cap); llama-server's grammar bounds them.
#[tokio::test]
async fn llama_chat_bounds_refs_in_the_grammar() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/chat/completions")
        .match_body(Matcher::PartialJson(json!({
            "response_format": {"type": "json_object", "schema": {"properties": {"refs": {
                "maxItems": 3,
                "items": {"properties": {"text": {"maxLength": 160}}}
            }}}}
        })))
        .with_body("data: [DONE]\n\n")
        .create_async()
        .await;
    let schema = vprompt_core::prompt::schema::struct_schema(true);
    let v: Vec<_> = LlamaChat::new(s.url()).stream(&msgs(), &schema, 10).await.unwrap().collect().await;
    assert!(v.is_empty());
    m.assert_async().await;
}

/// OpenAI strict structured outputs reject length limits: the cloud schema stays as it is.
#[tokio::test]
async fn openai_chat_schema_has_no_length_limits() {
    let mut s = Server::new_async().await;
    let m = s
        .mock("POST", "/v1/chat/completions")
        .match_request(|r| {
            let b = String::from_utf8_lossy(r.body().unwrap()).to_string();
            !b.contains("maxLength") && !b.contains("maxItems")
        })
        .with_body("data: [DONE]\n\n")
        .create_async()
        .await;
    let schema = vprompt_core::prompt::schema::struct_schema(true);
    let chat = OpenAiChat::new(s.url(), "k", "gpt-5.4-mini", "none");
    let _: Vec<_> = chat.stream(&msgs(), &schema, 10).await.unwrap().collect().await;
    m.assert_async().await;
}
