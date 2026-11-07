use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::{self, BoxStream, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;
use vtext_core::check::output::Fallback;
use vtext_core::client::chat_stream::ChatStream;
use vtext_core::client::openai_asr::Asr;
use vtext_core::client::{ClientError, Result};
use vtext_core::context::claude::SessionContext;
use vtext_core::pipeline::{CapturedContext, PipelineEvent, Utterance, run};
use vtext_core::prompt::lang::Lang;
use vtext_core::prompt::struct_prompt::ChatMessage;

struct FakeAsr(std::result::Result<String, String>);

#[async_trait]
impl Asr for FakeAsr {
    async fn transcribe(&self, _wav: &[u8], _hotwords: &[String]) -> Result<String> {
        self.0.clone().map_err(ClientError)
    }
}

enum Mode {
    Chunks(Vec<String>),
    Pending,
    ChunksThenErr(Vec<String>),
}

struct FakeLlm {
    mode: Mode,
    seen: Arc<Mutex<Vec<ChatMessage>>>,
}

impl FakeLlm {
    fn new(mode: Mode) -> Self {
        Self { mode, seen: Arc::default() }
    }
    fn chunks(c: &[&str]) -> Self {
        Self::new(Mode::Chunks(c.iter().map(|s| s.to_string()).collect()))
    }
}

#[async_trait]
impl ChatStream for FakeLlm {
    async fn stream(&self, m: &[ChatMessage], _s: &Value, _n: usize) -> Result<BoxStream<'static, Result<String>>> {
        *self.seen.lock().unwrap() = m.to_vec();
        Ok(match &self.mode {
            Mode::Chunks(c) => stream::iter(c.clone().into_iter().map(Ok)).boxed(),
            Mode::Pending => stream::pending().boxed(),
            Mode::ChunksThenErr(c) => {
                stream::iter(c.clone().into_iter().map(Ok).chain([Err(ClientError("boom".into()))])).boxed()
            }
        })
    }
}

fn utt(ctx: Option<CapturedContext>, cloud: bool) -> Utterance {
    Utterance { wav: vec![1, 2, 3], context: ctx, lang: Lang::Zh, cloud }
}

async fn collect(u: Utterance, asr: &FakeAsr, llm: &FakeLlm) -> Vec<PipelineEvent> {
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(u, asr, llm, tx)).await.expect("pipeline hung");
    let mut v = vec![];
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

const TRANSCRIPT: &str = "把登录接口的超时时间改成三十秒然后补一个单元测试";

#[tokio::test]
async fn happy_path_events_order() {
    let json = format!(
        r#"{{"clean":"{TRANSCRIPT}","structured":"修改登录接口超时为三十秒，并补充单元测试。","template":"feature","refs":[]}}"#
    );
    let (a, b) = json.split_at(json.len() / 2);
    let (a, b) = (a.to_string(), b.to_string());
    let llm = FakeLlm::chunks(&[&a, &b]);
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    assert!(matches!(&ev[0], PipelineEvent::Transcript(t) if t == TRANSCRIPT));
    let pos = |f: &dyn Fn(&PipelineEvent) -> bool| ev.iter().position(|e| f(e)).expect("event missing");
    let partial = pos(&|e| matches!(e, PipelineEvent::CleanPartial(_)));
    let done_clean = pos(&|e| matches!(e, PipelineEvent::CleanDone(c) if c == TRANSCRIPT));
    let sp = pos(&|e| matches!(e, PipelineEvent::StructuredPartial(_)));
    assert!(0 < partial && partial < done_clean && done_clean < sp);
    // No consecutive duplicate partials.
    let sparts: Vec<_> = ev.iter().filter_map(|e| if let PipelineEvent::StructuredPartial(s) = e { Some(s) } else { None }).collect();
    assert!(sparts.windows(2).all(|w| w[0] != w[1]));
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.clean, TRANSCRIPT);
            assert_eq!(o.template, "feature");
            assert!(o.fallback.is_none());
        }
        e => panic!("last event {e:?}"),
    }
    assert_eq!(ev.iter().filter(|e| matches!(e, PipelineEvent::Done(_))).count(), 1);
}

#[tokio::test]
async fn stream_cut_mid_clean_falls_back_with_transcript() {
    let llm = FakeLlm::chunks(&[r#"{"clean":"半句"#]);
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.fallback, Some(Fallback::BadJson));
            assert_eq!(o.clean, TRANSCRIPT);
        }
        e => panic!("last event {e:?}"),
    }
}

#[tokio::test]
async fn stream_error_still_emits_done() {
    let llm = FakeLlm::new(Mode::ChunksThenErr(vec![r#"{"clean":"半"#.into()]));
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    assert!(matches!(ev.last().unwrap(), PipelineEvent::Done(o) if o.clean == TRANSCRIPT));
}

fn ctx_with_key() -> CapturedContext {
    CapturedContext {
        session: None,
        git: None,
        terminal: "$ export KEY=sk-proj-abcdefghijklmnopqrstuvwxyz123456\nerror: failed".into(),
        project_vocab: vec![],
        label: "t".into(),
    }
}

fn joined(llm: &FakeLlm) -> String {
    llm.seen.lock().unwrap().iter().map(|m| m.content.clone()).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn cloud_redacts_context_but_local_does_not() {
    let cloud = FakeLlm::chunks(&["{}"]);
    collect(utt(Some(ctx_with_key()), true), &FakeAsr(Ok(TRANSCRIPT.into())), &cloud).await;
    assert!(!joined(&cloud).contains("sk-proj-abcdefghijklmnopqrstuvwxyz123456"));
    assert!(joined(&cloud).contains("error: failed"));
    let local = FakeLlm::chunks(&["{}"]);
    collect(utt(Some(ctx_with_key()), false), &FakeAsr(Ok(TRANSCRIPT.into())), &local).await;
    assert!(joined(&local).contains("sk-proj-abcdefghijklmnopqrstuvwxyz123456"));
}

#[tokio::test]
async fn asr_error_emits_failed() {
    let llm = FakeLlm::chunks(&["{}"]);
    let ev = collect(utt(None, false), &FakeAsr(Err("HTTP 500".into())), &llm).await;
    assert_eq!(ev.len(), 1);
    assert!(matches!(&ev[0], PipelineEvent::Failed(m) if m.contains("HTTP 500")));
}

#[tokio::test]
async fn hotword_fixes_name_from_session() {
    let session = SessionContext { names: vec!["sign_test_p".into()], ..Default::default() };
    let ctx = CapturedContext {
        session: Some(session),
        git: None,
        terminal: String::new(),
        project_vocab: vec![],
        label: "t".into(),
    };
    let llm = FakeLlm::chunks(&["{}"]);
    let ev = collect(utt(Some(ctx), false), &FakeAsr(Ok("看一下 sign test p 这个函数".into())), &llm).await;
    assert!(matches!(&ev[0], PipelineEvent::Transcript(t) if t.contains("sign_test_p")), "{:?}", ev[0]);
}

#[tokio::test(start_paused = true)]
async fn llm_deadline_60s_emits_done() {
    let llm = FakeLlm::new(Mode::Pending);
    let (tx, mut rx) = mpsc::channel(64);
    let asr = FakeAsr(Ok(TRANSCRIPT.into()));
    // Paused time auto-advances while everything is idle, so the 60 s deadline fires instantly.
    timeout(Duration::from_secs(90), run(utt(None, false), &asr, &llm, tx)).await.expect("deadline not enforced");
    let mut last = None;
    while let Ok(e) = rx.try_recv() {
        last = Some(e);
    }
    assert!(matches!(last, Some(PipelineEvent::Done(o)) if o.clean == TRANSCRIPT));
}

#[tokio::test]
async fn dropped_receiver_stops_promptly() {
    let llm = FakeLlm::new(Mode::Pending);
    let (tx, rx) = mpsc::channel(1);
    let asr = FakeAsr(Ok(TRANSCRIPT.into()));
    let h = tokio::spawn({
        let u = utt(None, false);
        async move { run(u, &asr, &llm, tx).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(rx);
    timeout(Duration::from_secs(2), h).await.expect("did not stop").unwrap();
}
