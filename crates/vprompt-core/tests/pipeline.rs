use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::{self, BoxStream, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;
use vprompt_core::check::output::Fallback;
use vprompt_core::client::chat_stream::ChatStream;
use vprompt_core::client::openai_asr::Asr;
use vprompt_core::client::{ClientError, Result};
use vprompt_core::context::claude::SessionContext;
use vprompt_core::pipeline::{CapturedContext, LOOP_TAIL, PipelineEvent, TemplateJob, Utterance, generate_output, run};
use vprompt_core::prompt::lang::Lang;
use vprompt_core::prompt::struct_prompt::ChatMessage;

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
    /// `prefix`, then `unit` forever (a degenerate repetition loop).
    Repeat(String, String),
}

struct FakeLlm {
    mode: Mode,
    seen: Arc<Mutex<Vec<ChatMessage>>>,
    /// Repeated units pulled from a `Repeat` stream (how quickly a loop was cut).
    pulled: Arc<AtomicUsize>,
}

impl FakeLlm {
    fn new(mode: Mode) -> Self {
        Self { mode, seen: Arc::default(), pulled: Arc::default() }
    }
    fn pulled(&self) -> usize {
        self.pulled.load(Ordering::SeqCst)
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
            Mode::Repeat(prefix, unit) => {
                // Yield per chunk like a real network stream, so timeouts can fire.
                let pulled = self.pulled.clone();
                let units = stream::repeat(unit.clone()).map(move |u| {
                    pulled.fetch_add(1, Ordering::SeqCst);
                    u
                });
                let units = units.then(|u| async move {
                    tokio::task::yield_now().await;
                    Ok(u)
                });
                stream::iter([Ok(prefix.clone())]).chain(units).boxed()
            }
            Mode::ChunksThenErr(c) => {
                stream::iter(c.clone().into_iter().map(Ok).chain([Err(ClientError("boom".into()))])).boxed()
            }
        })
    }
}

fn utt(ctx: Option<CapturedContext>, cloud: bool) -> Utterance {
    Utterance {
        wav: vec![1, 2, 3],
        context: ctx,
        lang: Lang::Zh,
        cloud,
        local_turn_chars: vprompt_core::context::vocab::TURN_CHARS,
        template: None,
    }
}

async fn collect(u: Utterance, asr: &FakeAsr, llm: &FakeLlm) -> Vec<PipelineEvent> {
    let (tx, mut rx) = mpsc::channel(256);
    // Only a hang guard: how quickly a loop is cut is checked by counting chunks
    // (`assert_cut_quickly`), which does not depend on the machine's speed.
    timeout(Duration::from_secs(20), run(u, asr, llm, tx)).await.expect("pipeline hung");
    let mut v = vec![];
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

/// The loop check runs on every chunk, so a loop of `unit` is cut once the
/// last `LOOP_TAIL` chars are all repeats: at most that many units plus slack
/// for the unit boundary and the prefix.
fn assert_cut_quickly(llm: &FakeLlm, unit: &str) {
    let max = LOOP_TAIL / unit.chars().count() + 3;
    let n = llm.pulled();
    assert!(n > 0 && n <= max, "loop cut after {n} chunks (max {max})");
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

// Fake OpenAI-shaped key, split so the source has no contiguous key-shaped string.
const OPENAI_KEY: &str = concat!("sk-", "proj-", "abcdefghijklmnopqrstuvwxyz123456");

fn ctx_with_key() -> CapturedContext {
    CapturedContext {
        session: None,
        git: None,
        terminal: format!("$ export KEY={OPENAI_KEY}\nerror: failed"),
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
    assert!(!joined(&cloud).contains(OPENAI_KEY));
    assert!(joined(&cloud).contains("error: failed"));
    let local = FakeLlm::chunks(&["{}"]);
    collect(utt(Some(ctx_with_key()), false), &FakeAsr(Ok(TRANSCRIPT.into())), &local).await;
    assert!(joined(&local).contains(OPENAI_KEY));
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

/// Records the hotwords it was given.
struct RecAsr {
    text: String,
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Asr for RecAsr {
    async fn transcribe(&self, _wav: &[u8], hotwords: &[String]) -> Result<String> {
        *self.seen.lock().unwrap() = hotwords.to_vec();
        Ok(self.text.clone())
    }
}

// Fake secrets for the redaction tests. Each is split with concat! so the source never
// contains a contiguous key-shaped string (keeps secret scanners from flagging test data).
const STRIPE: &str = concat!("sk_", "live_", "51HxAbC9dEfGhIjKlMnOpQrStUvWx");
const DJANGO: &str = concat!("django_", "insecure_", "9f8e7d6c5b4a3f2e1d0c9b8a");
const HF: &str = concat!("hf_", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789");
const DB_PW: &str = "s3cret_pw";
const GOOGLE: &str = concat!("AI", "za", "SyD-abc_DEF0123456789abcdefghijklmn");
const NPM: &str = concat!("npm_", "a1B2c3D4e5F6a1B2c3D4e5F6a1B2c3D4e5F6");
const SESSION_PW: &str = "Pa55w0rd_hunter_2024";

fn secret_ctx() -> CapturedContext {
    use vprompt_core::context::claude::Turn;
    use vprompt_core::context::git::GitContext;
    let terminal = format!(
        "$ cat .env\nSTRIPE_KEY={STRIPE}\nSECRET_KEY={DJANGO}\nHF_TOKEN={HF}\n\
         DATABASE_URL=postgres://admin:{DB_PW}@db/app\n{GOOGLE}\nNPM_TOKEN={NPM}\n\
         error: token_count overflow in parse_header"
    );
    let reply = format!("Set `{HF}` and `{STRIPE}` then call `load_settings`.");
    let session = SessionContext {
        files_touched: vec!["src/settings.py".into()],
        errors: vec![format!("auth failed: password={SESSION_PW}")],
        last_reply: reply.clone(),
        names: vec![HF.into(), STRIPE.into(), "load_settings".into()],
        recent_turns: vec![
            Turn { role: "user".into(), text: format!("my key is {GOOGLE}") },
            Turn { role: "assistant".into(), text: reply },
        ],
    };
    let git = GitContext {
        changed_files: vec!["src/app.py".into(), format!("keys/{NPM}.txt")],
        functions: vec!["connect_db".into(), DJANGO.into()],
        diff: String::new(),
    };
    CapturedContext {
        session: Some(session),
        git: Some(git),
        terminal,
        project_vocab: vec!["vprompt_core".into(), HF.into()],
        label: "t".into(),
    }
}

#[tokio::test]
async fn cloud_sends_no_secret_to_asr_or_llm() {
    let seen = Arc::new(Mutex::new(vec![]));
    let asr = RecAsr { text: TRANSCRIPT.into(), seen: seen.clone() };
    let llm = FakeLlm::chunks(&["{}"]);
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(utt(Some(secret_ctx()), true), &asr, &llm, tx)).await.unwrap();
    while rx.try_recv().is_ok() {}
    let words = seen.lock().unwrap().clone();
    let sent = joined(&llm);
    for secret in [STRIPE, DJANGO, HF, DB_PW, GOOGLE, NPM, SESSION_PW, "51HxAbC9", "9f8e7d6c5b4a", "abc_DEF0123"] {
        assert!(!words.iter().any(|w| w.contains(secret)), "ASR hotwords leak {secret}: {words:?}");
        assert!(!sent.contains(secret), "LLM prompt leaks {secret}");
    }
    assert!(!words.iter().any(|w| w.contains("***")), "masked hotword sent: {words:?}");
    let mut dedup = words.clone();
    dedup.dedup();
    assert_eq!(words.len(), dedup.len());
    // Ordinary code names survive.
    for keep in ["token_count", "parse_header", "load_settings", "connect_db", "app.py", "vprompt_core", "STRIPE_KEY"] {
        assert!(words.iter().any(|w| w == keep), "lost {keep}: {words:?}");
    }
    assert!(sent.contains("token_count"));
}

#[tokio::test]
async fn local_keeps_context_hotwords() {
    let seen = Arc::new(Mutex::new(vec![]));
    let asr = RecAsr { text: TRANSCRIPT.into(), seen: seen.clone() };
    let llm = FakeLlm::chunks(&["{}"]);
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(utt(Some(secret_ctx()), false), &asr, &llm, tx)).await.unwrap();
    while rx.try_recv().is_ok() {}
    assert!(seen.lock().unwrap().iter().any(|w| w == "load_settings"));
}

#[tokio::test]
async fn made_up_identifier_is_marked_suspect() {
    let structured = "## 任务\n把登录接口的超时时间改成三十秒（`auth/login.ts` 里的 `LOGIN_TIMEOUT`），然后补一个单元测试";
    let json = serde_json::json!({"clean": TRANSCRIPT, "structured": structured, "template": "feature", "refs": []});
    let llm = FakeLlm::chunks(&[&json.to_string()]);
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.fallback, None, "{o:?}");
            assert!(o.suspect);
            assert_eq!(o.structured, structured);
            assert_eq!(o.template, "feature");
            assert!(o.additions.iter().any(|a| a.contains("LOGIN_TIMEOUT")), "{:?}", o.additions);
        }
        e => panic!("last event {e:?}"),
    }
}

#[tokio::test]
async fn cloud_drops_names_the_redaction_masked_in_the_reply() {
    use vprompt_core::context::claude::Turn;
    // The reply puts the secret alone in backticks after a `password:` label: the name list was
    // extracted from the raw reply, but the redacted reply no longer has it.
    let reply = "The database password: `s3cret_pw`, then call `load_settings`.";
    let session = SessionContext {
        last_reply: reply.into(),
        names: vec!["s3cret_pw".into(), "load_settings".into()],
        recent_turns: vec![Turn { role: "assistant".into(), text: reply.into() }],
        ..Default::default()
    };
    let ctx = CapturedContext { session: Some(session), label: "t".into(), ..Default::default() };
    let seen = Arc::new(Mutex::new(vec![]));
    let asr = RecAsr { text: TRANSCRIPT.into(), seen: seen.clone() };
    let llm = FakeLlm::chunks(&["{}"]);
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(utt(Some(ctx.clone()), true), &asr, &llm, tx)).await.unwrap();
    while rx.try_recv().is_ok() {}
    let words = seen.lock().unwrap().clone();
    assert!(!words.iter().any(|w| w.contains("s3cret_pw")), "hotwords leak the secret: {words:?}");
    assert!(!joined(&llm).contains("s3cret_pw"), "LLM prompt leaks the secret");
    assert!(words.iter().any(|w| w == "load_settings"), "{words:?}");
    // Local runs keep every name.
    let asr = RecAsr { text: TRANSCRIPT.into(), seen: seen.clone() };
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(utt(Some(ctx), false), &asr, &FakeLlm::chunks(&["{}"]), tx)).await.unwrap();
    while rx.try_recv().is_ok() {}
    assert!(seen.lock().unwrap().iter().any(|w| w == "s3cret_pw"));
}

fn transcript_of(ev: &[PipelineEvent]) -> String {
    ev.iter()
        .find_map(|e| if let PipelineEvent::Transcript(t) = e { Some(t.clone()) } else { None })
        .expect("transcript event")
}

#[tokio::test]
async fn spoken_test_file_stem_is_joined_to_the_name() {
    // Local ASR writes snake names with spaces or hyphens; the context only has the file name.
    let ctx = CapturedContext {
        session: Some(SessionContext { files_touched: vec!["tests/test_struct.py".into()], ..Default::default() }),
        ..Default::default()
    };
    for heard in ["改完把test struct跑一下，看看有没有问题", "改完把test-struct跑一下，看看有没有问题"] {
        let ev = collect(utt(Some(ctx.clone()), false), &FakeAsr(Ok(heard.into())), &FakeLlm::chunks(&["{}"])).await;
        assert!(transcript_of(&ev).contains("test_struct跑"), "{heard} -> {}", transcript_of(&ev));
    }
}

#[tokio::test]
async fn slash_separated_words_join_to_a_snake_name() {
    let ctx = CapturedContext { project_vocab: vec!["extract_project_vocab".into()], ..Default::default() };
    let heard = "我改了extract/project/vocab的默认limit，从二百改成了一百";
    let ev = collect(utt(Some(ctx), false), &FakeAsr(Ok(heard.into())), &FakeLlm::chunks(&["{}"])).await;
    assert!(transcript_of(&ev).contains("extract_project_vocab的默认"), "{}", transcript_of(&ev));
}

#[tokio::test]
async fn ascii_prefix_chinese_name_is_restored() {
    let ctx = CapturedContext { terminal: String::new(), project_vocab: vec!["A_轮次".into()], ..Default::default() };
    for heard in ["还是找不到a轮次这一列", "还是找不到A轮次这一列", "还是找不到 a 轮次这一列", "还是找不到A-轮次这一列"] {
        let ev = collect(utt(Some(ctx.clone()), false), &FakeAsr(Ok(heard.into())), &FakeLlm::chunks(&["{}"])).await;
        assert!(transcript_of(&ev).contains("A_轮次这一列"), "{heard} -> {}", transcript_of(&ev));
    }
    // Not inside a longer ASCII word.
    let ev = collect(utt(Some(ctx), false), &FakeAsr(Ok("找不到data轮次这一列".into())), &FakeLlm::chunks(&["{}"])).await;
    assert!(transcript_of(&ev).contains("data轮次"), "{}", transcript_of(&ev));
}

#[tokio::test]
async fn local_prompt_keeps_context_names_in_refs() {
    let ctx = CapturedContext {
        session: Some(SessionContext { last_reply: "看了 `prompts.py`".into(), ..Default::default() }),
        terminal: "error: boom".into(),
        ..Default::default()
    };
    let system_for = |cloud: bool| {
        let ctx = ctx.clone();
        async move {
            let llm = FakeLlm::chunks(&["{}"]);
            // A deictic cue makes the prompt request refs (and the local strict rule).
            let heard = format!("还是那个报错：{TRANSCRIPT}");
            collect(utt(Some(ctx), cloud), &FakeAsr(Ok(heard)), &llm).await;
            let seen = llm.seen.lock().unwrap().clone();
            seen[0].content.clone()
        }
    };
    let (local, cloud) = (system_for(false).await, system_for(true).await);
    assert!(local.starts_with(&cloud), "local = cloud system + extra rule");
    let extra = &local[cloud.len()..];
    assert!(extra.contains("只放进 refs"), "{extra}");
    assert!(!cloud.contains("只放进 refs"));
}

#[tokio::test]
async fn local_turn_budget_reaches_the_prompt() {
    use vprompt_core::context::claude::Turn;
    use vprompt_core::context::vocab::{LOCAL_TURN_CHARS, TURN_CHARS};
    let ctx = CapturedContext {
        session: Some(SessionContext {
            recent_turns: vec![Turn { role: "assistant".into(), text: "B".repeat(3000) }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let system_for = |chars: usize| {
        let ctx = ctx.clone();
        async move {
            let llm = FakeLlm::chunks(&["{}"]);
            let u = Utterance {
                wav: vec![1, 2, 3],
                context: Some(ctx),
                lang: Lang::Zh,
                cloud: false,
                local_turn_chars: chars,
                template: None,
            };
            collect(u, &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
            // The <context> block lives in the final user message, not the system message.
            llm.seen.lock().unwrap().last().unwrap().content.clone()
        }
    };
    assert_eq!(system_for(LOCAL_TURN_CHARS).await.matches('B').count(), 400);
    assert_eq!(system_for(TURN_CHARS).await.matches('B').count(), 1500);
}

#[tokio::test]
async fn hyphenated_file_slug_is_not_a_name() {
    // `ab-report.md` is a document slug; "ab report" (a command the user said) is left alone.
    let ctx = CapturedContext {
        session: Some(SessionContext { files_touched: vec!["ab-report.md".into()], ..Default::default() }),
        ..Default::default()
    };
    let heard = "我刚才又跑了一遍ab report，还是找不到那一列";
    let ev = collect(utt(Some(ctx), false), &FakeAsr(Ok(heard.into())), &FakeLlm::chunks(&["{}"])).await;
    assert!(transcript_of(&ev).contains("ab report"), "{}", transcript_of(&ev));
}

const STRUCTURED: &str = "修改登录接口超时为三十秒，并补充单元测试。";

#[tokio::test]
async fn repetition_loop_in_refs_is_cut_and_the_result_kept() {
    // Seen with Gemma 4 E2B: a quoted code line degenerates into "\t\t\t..." until the token cap.
    let prefix = format!(
        r#"{{"clean":"{TRANSCRIPT}","structured":"{STRUCTURED}","template":"feature","refs":[{{"source":"agent","text":"def f():"#
    );
    let llm = FakeLlm::new(Mode::Repeat(prefix, r"\t".into()));
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    assert_cut_quickly(&llm, r"\t");
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.fallback, None, "{o:?}");
            assert_eq!(o.clean, TRANSCRIPT);
            assert_eq!(o.structured, STRUCTURED);
            assert_eq!(o.template, "feature");
            assert!(o.refs.is_empty());
        }
        e => panic!("last event {e:?}"),
    }
}

#[tokio::test]
async fn repetition_loop_in_structured_falls_back_quickly() {
    let prefix = format!(r###"{{"clean":"{TRANSCRIPT}","structured":"## 待确认\n"###);
    let llm = FakeLlm::new(Mode::Repeat(prefix, r"- 是否需要保留 `raw` 字段？\n".into()));
    let ev = collect(utt(None, false), &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
    assert_cut_quickly(&llm, r"- 是否需要保留 `raw` 字段？\n");
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.fallback, Some(Fallback::BadJson));
            assert_eq!(o.clean, TRANSCRIPT);
        }
        e => panic!("last event {e:?}"),
    }
}

#[test]
fn long_repeating_unit_is_a_loop() {
    use vprompt_core::pipeline::looping;
    // Qwen3.5-2B repeated this 154-char list item block; the old 80-char unit limit missed it and
    // the reply ran to the token cap (e2e s07 bad_json fallback).
    let unit = "- `tests/test_ideal_drafts_files_and_never_overwrites.py`\n- `tests/test_ideal_redraft_keeps_confirmed.py`\n";
    assert!(unit.chars().count() > 80 && unit.chars().count() < 200, "{}", unit.chars().count());
    assert!(looping(&format!("{}{}", "x".repeat(500), unit.repeat(10))));
    // Twice is not a loop: the periodic tail is too short.
    assert!(!looping(&unit.repeat(2)));
}

#[test]
fn punctuation_only_periodic_output_is_not_a_loop() {
    use vprompt_core::pipeline::looping;
    // A long Markdown table separator row is periodic but punctuation-only: legitimate content.
    let row = "|---|---|---|---|---|\n";
    assert!(!looping(&row.repeat(80)));
}

#[test]
fn ordinary_long_output_is_not_a_loop() {
    use vprompt_core::pipeline::looping;
    let dir = format!("{}/src/prompt/s4", env!("CARGO_MANIFEST_DIR"));
    let text: String = ["ex1_zh.md", "ex2_zh.md", "ex3_zh.md", "ex1_en.md"]
        .iter()
        .map(|f| std::fs::read_to_string(format!("{dir}/{f}")).unwrap())
        .collect();
    assert!(text.chars().count() > 400);
    assert!(!looping(&text));
    assert!(looping(&format!("{text}{}", "- 是否需要保留 `raw` 字段？
".repeat(60))));
    assert!(!looping("short"));
}

// ---- non-agent templates ----

fn tpl(id: &str, lang: Option<Lang>) -> Option<TemplateJob> {
    Some(TemplateJob {
        id: id.into(),
        instructions: vprompt_core::template::builtin_instructions(id).map(str::to_string),
        lang,
    })
}

const MAIL_SAID: &str = "帮我跟王老师说一下作业我要晚交两天因为生病了";

#[tokio::test]
async fn template_utterance_streams_clean_and_output_without_context() {
    let seen = Arc::new(Mutex::new(vec![]));
    let asr = RecAsr { text: MAIL_SAID.into(), seen: seen.clone() };
    let reply = serde_json::json!({
        "clean": "帮我跟王老师说一下，作业我要晚交两天，因为生病了。",
        "output": "主题：作业延期

王老师，您好：
我生病了，作业要晚交两天。

[你的名字]",
    })
    .to_string();
    let mid = reply.char_indices().nth(reply.chars().count() / 2).unwrap().0;
    let (a, b) = reply.split_at(mid);
    let llm = FakeLlm::chunks(&[a, b]);
    let mut u = utt(Some(secret_ctx()), false);
    u.template = tpl("email", None);
    let (tx, mut rx) = mpsc::channel(256);
    timeout(Duration::from_secs(2), run(u, &asr, &llm, tx)).await.unwrap();
    let mut ev = vec![];
    while let Ok(e) = rx.try_recv() {
        ev.push(e);
    }
    // Only the project vocabulary is used as hotwords; no session/terminal/git words.
    let words = seen.lock().unwrap().clone();
    assert!(words.iter().any(|w| w == "vprompt_core"), "{words:?}");
    for leak in ["token_count", "load_settings", "connect_db", "app.py", "settings.py"] {
        assert!(!words.iter().any(|w| w == leak), "context word {leak} used: {words:?}");
    }
    let sent = joined(&llm);
    assert!(!sent.contains("<context>") && !sent.contains("token_count") && !sent.contains("load_settings"), "{sent}");
    assert!(sent.contains("主题行"), "email instructions in the prompt");
    assert!(ev.iter().any(|e| matches!(e, PipelineEvent::CleanDone(_))));
    assert!(ev.iter().any(|e| matches!(e, PipelineEvent::StructuredPartial(s) if s.starts_with("主题"))));
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.template, "email");
            assert!(o.structured.contains("王老师，您好"));
            assert!(o.refs.is_empty() && !o.suspect, "no refs, no fidelity check");
        }
        e => panic!("last event {e:?}"),
    }
}

#[tokio::test]
async fn template_language_follows_the_job_or_the_speech() {
    let reply = r#"{"clean": "tell John the meeting moved to Friday.", "output": "Hi John"}"#;
    let system_for = |job: Option<TemplateJob>, said: &'static str| async move {
        let llm = FakeLlm::chunks(&[reply]);
        let mut u = utt(None, true);
        u.template = job;
        collect(u, &FakeAsr(Ok(said.into())), &llm).await;
        llm.seen.lock().unwrap()[0].content.clone()
    };
    // Pinned by the page / template.
    assert!(system_for(tpl("teams", Some(Lang::En)), "跟他说会议改到周五了").await.contains("English"));
    assert!(!system_for(tpl("teams", Some(Lang::Zh)), "tell John the meeting moved to Friday").await.contains("English"));
    // Undecided page: the spoken language.
    assert!(system_for(tpl("teams", None), "tell John the meeting moved to Friday").await.contains("English"));
    assert!(!system_for(tpl("teams", None), "跟他说会议改到周五了").await.contains("English"));
}

#[tokio::test]
async fn plain_template_asks_for_clean_only() {
    let llm = FakeLlm::chunks(&[r#"{"clean": "帮我跟王老师说一下，作业我要晚交两天，因为生病了。"}"#]);
    let mut u = utt(None, false);
    u.template = tpl("plain", None);
    let ev = collect(u, &FakeAsr(Ok(MAIL_SAID.into())), &llm).await;
    assert!(!joined(&llm).contains("output"));
    match ev.last().unwrap() {
        PipelineEvent::Done(o) => {
            assert_eq!(o.template, "none");
            assert_eq!(o.structured, o.clean);
        }
        e => panic!("last event {e:?}"),
    }
}

#[tokio::test]
async fn switch_generates_only_the_output_from_the_clean_text() {
    let llm = FakeLlm::chunks(&[r#"{"output": "Hi John,
the meeting moved to Friday."}"#]);
    let out = generate_output("跟 John 说会议改到周五。", Lang::En, "一条 Teams 消息", &llm).await.unwrap();
    assert_eq!(out, "Hi John,
the meeting moved to Friday.");
    let seen = llm.seen.lock().unwrap().clone();
    assert_eq!(seen[1].content, "<clean>跟 John 说会议改到周五。</clean>");
    let bad = FakeLlm::chunks(&["{}"]);
    assert!(generate_output("x", Lang::Zh, "y", &bad).await.is_err());
}

#[tokio::test]
async fn warm_up_sends_the_local_agent_prompt_and_drains_the_stream() {
    let llm = FakeLlm::chunks(&[r#"{"clean":"好","#, r#""structured":"好"}"#]);
    let asr = RecAsr { text: "好".into(), seen: Arc::default() };
    vprompt_core::pipeline::warm_up(&asr, &llm, b"RIFF", Lang::Zh).await;
    let seen = llm.seen.lock().unwrap().clone();
    // Same system prompt and examples as a local agent utterance without context, so
    // the server's prompt cache already holds that prefix for the first real request.
    let want = vprompt_core::prompt::struct_prompt::build_struct_messages_with("x", &[], Lang::Zh, None, true);
    assert_eq!(seen.len(), want.len());
    assert_eq!(seen[..want.len() - 1], want[..want.len() - 1]);
}

#[tokio::test(start_paused = true)]
async fn warm_up_gives_up_on_errors_and_hangs() {
    let llm = FakeLlm::new(Mode::Pending);
    let t = tokio::time::Instant::now();
    vprompt_core::pipeline::warm_up(&FakeAsr(Err("down".into())), &llm, b"RIFF", Lang::En).await;
    assert!(t.elapsed() <= Duration::from_secs(61), "{:?}", t.elapsed());
}

/// Names in the final user message of the LLM call (the prompt vocabulary).
fn vocab_in_prompt(seen: &[ChatMessage], names: &[String]) -> usize {
    let last = &seen.last().unwrap().content;
    names.iter().filter(|n| last.contains(n.as_str())).count()
}

#[tokio::test]
async fn lean_local_prompt_has_no_context_and_a_short_vocab() {
    use vprompt_core::context::vocab::{LOCAL_TURN_CHARS, NO_PROMPT_CONTEXT};
    let names: Vec<String> = (0..30).map(|i| format!("ProjectName{i:02}")).collect();
    let ctx = CapturedContext {
        terminal: "cargo test\nerror: ProjectName00 failed".into(),
        project_vocab: names.clone(),
        ..Default::default()
    };
    let run_with = |turn_chars: usize| {
        let ctx = ctx.clone();
        async move {
            let llm = FakeLlm::chunks(&[r#"{"clean":"好","structured":"好"}"#]);
            let mut u = utt(Some(ctx), false);
            u.local_turn_chars = turn_chars;
            collect(u, &FakeAsr(Ok(TRANSCRIPT.into())), &llm).await;
            llm.seen.lock().unwrap().clone()
        }
    };
    // Lean (CPU-only Mac): no <context> block, at most 12 vocabulary words.
    let lean = run_with(NO_PROMPT_CONTEXT).await;
    assert!(!lean.last().unwrap().content.contains("<context>"));
    assert!(vocab_in_prompt(&lean, &names) <= 12, "{}", vocab_in_prompt(&lean, &names));
    // Other local tiers are unchanged: context block and the full vocabulary.
    let full = run_with(LOCAL_TURN_CHARS).await;
    assert!(full.last().unwrap().content.contains("<context>"));
    assert!(vocab_in_prompt(&full, &names) > 12, "{}", vocab_in_prompt(&full, &names));
}
