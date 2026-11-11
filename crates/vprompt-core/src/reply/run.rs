//! The two model calls of the reply assistant.

use std::time::Duration;

use futures::StreamExt;
use tokio::time::Instant;

use super::analysis::{Analysis, analysis_schema, parse_analysis, parse_rewrite, rewrite_schema};
use super::conversation::Conversation;
use super::prompt::{build_analysis_messages, build_rewrite_messages};
use crate::client::chat_stream::ChatStream;
use crate::pipeline::looping;
use crate::prompt::lang::Lang;
use crate::prompt::struct_prompt::ChatMessage;

/// Analysis (local models can be slow on the first call).
pub const ANALYZE_DEADLINE: Duration = Duration::from_secs(90);
pub const REWRITE_DEADLINE: Duration = Duration::from_secs(60);

/// One analysis call; one retry when the reply does not validate (e.g. only
/// two replies). `cloud` redacts secrets and uses the strict schema.
pub async fn analyze(conv: &Conversation, lang: Lang, cloud: bool, llm: &dyn ChatStream) -> Result<Analysis, String> {
    let msgs = build_analysis_messages(conv, lang, cloud);
    // OpenAI strict mode gets the plain schema; llama-server's grammar also bounds the array.
    let schema = analysis_schema(!cloud);
    let chars = conv.target_text().chars().count() + conv.context.iter().map(|m| m.text.chars().count()).sum::<usize>();
    let deadline = Instant::now() + ANALYZE_DEADLINE;
    let mut last = String::new();
    for _ in 0..2 {
        let raw = collect(llm, &msgs, &schema, chars, deadline).await?;
        match parse_analysis(&raw) {
            Ok(a) => return Ok(a),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Rewrites `reply` by the spoken `instruction`.
pub async fn rewrite(
    message: &str,
    reply: &str,
    instruction: &str,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
) -> Result<String, String> {
    let msgs = build_rewrite_messages(message, reply, instruction, lang, cloud);
    let deadline = Instant::now() + REWRITE_DEADLINE;
    let raw = collect(llm, &msgs, &rewrite_schema(), reply.chars().count() + instruction.chars().count(), deadline).await?;
    parse_rewrite(&raw)
}

/// The whole streamed reply, or an error (never containing message text).
async fn collect(
    llm: &dyn ChatStream,
    msgs: &[ChatMessage],
    schema: &serde_json::Value,
    chars: usize,
    deadline: Instant,
) -> Result<String, String> {
    let mut stream = match tokio::time::timeout_at(deadline, llm.stream(msgs, schema, chars)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(format!("model: {e}")),
        Err(_) => return Err("model: timed out".into()),
    };
    let mut raw = String::new();
    loop {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(Some(Ok(chunk))) => {
                raw.push_str(&chunk);
                if looping(&raw) {
                    return Err("model: output loops".into());
                }
            }
            Ok(Some(Err(e))) => return Err(format!("model: {e}")),
            Ok(None) => return Ok(raw),
            Err(_) => return Err("model: timed out".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::Result as CResult;
    use crate::prompt::struct_prompt::ChatMessage;
    use async_trait::async_trait;
    use futures::stream::{BoxStream, StreamExt};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    /// Replies with the queued answers in order (the last one repeats); records requests.
    struct Script {
        answers: Vec<String>,
        seen: Mutex<Vec<(Vec<ChatMessage>, Value)>>,
    }
    impl Script {
        fn new(answers: Vec<String>) -> Self {
            Self { answers, seen: Mutex::new(vec![]) }
        }
        fn calls(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }
    #[async_trait]
    impl ChatStream for Script {
        async fn stream(&self, m: &[ChatMessage], s: &Value, _n: usize) -> CResult<BoxStream<'static, CResult<String>>> {
            let i = {
                let mut seen = self.seen.lock().unwrap();
                seen.push((m.to_vec(), s.clone()));
                seen.len() - 1
            };
            let a = self.answers[i.min(self.answers.len() - 1)].clone();
            let parts: Vec<CResult<String>> =
                a.chars().collect::<Vec<_>>().chunks(7).map(|c| Ok(c.iter().collect())).collect();
            Ok(futures::stream::iter(parts).boxed())
        }
    }

    fn answer(n: usize) -> String {
        let replies: Vec<Value> =
            (0..n).map(|i| json!({"text": format!("回复{i}"), "reason": "r", "analysis": "a"})).collect();
        json!({"intent": "催上线", "risk": {"level": "high", "reason": "承诺"}, "replies": replies}).to_string()
    }

    fn conv() -> Conversation {
        Conversation::from_selection("这个需求周五前能上线吗？客户在催 password=hunter2secret99").unwrap()
    }

    #[tokio::test]
    async fn analysis_is_parsed_with_the_right_schema() {
        let llm = Script::new(vec![answer(4)]);
        let a = analyze(&conv(), Lang::Zh, true, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 4);
        assert_eq!(llm.calls(), 1);
        let seen = llm.seen.lock().unwrap();
        // Cloud: strict schema without array bounds, and redacted input.
        assert!(seen[0].1["properties"]["replies"].get("minItems").is_none());
        let sent: String = seen[0].0.iter().map(|m| m.content.as_str()).collect();
        assert!(!sent.contains("hunter2secret99"), "{sent}");
    }

    #[tokio::test]
    async fn local_gets_bounded_schema_and_unredacted_input() {
        let llm = Script::new(vec![answer(3)]);
        analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        let seen = llm.seen.lock().unwrap();
        assert_eq!(seen[0].1["properties"]["replies"]["minItems"], json!(3));
        assert!(seen[0].0[1].content.contains("hunter2secret99"));
    }

    #[tokio::test]
    async fn an_invalid_reply_is_retried_once() {
        let llm = Script::new(vec![answer(2), answer(3)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 3);
        assert_eq!(llm.calls(), 2);

        let llm = Script::new(vec![answer(2)]);
        let e = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap_err();
        assert!(e.contains("replies"), "{e}");
        assert_eq!(llm.calls(), 2, "only one retry");
    }

    #[tokio::test]
    async fn rewrite_returns_the_new_text() {
        let llm = Script::new(vec![json!({"text": "可以，我下午三点前回复你。"}).to_string()]);
        let t = rewrite("周五能上线吗", "可以。", "加上我下午三点前回复", Lang::Zh, true, &llm).await.unwrap();
        assert_eq!(t, "可以，我下午三点前回复你。");
        assert_eq!(llm.seen.lock().unwrap()[0].1["required"], json!(["text"]));
        let bad = Script::new(vec![json!({"text": ""}).to_string()]);
        assert!(rewrite("a", "b", "c", Lang::Zh, true, &bad).await.is_err());
    }
}
