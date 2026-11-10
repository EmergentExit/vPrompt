//! End-to-end check: run one WAV through `pipeline::run` with real clients.
//!
//! Usage: run_clip --wav <file.wav> --mode cloud|local [--session <jsonl>] [--repo <dir>]
//!                 [--terminal <file>] [--names "a,b,c"] [--out <json>] [--raw-out <json>] [--asr-url U --llm-url U]
//! Template tests (no ASR): `--text <transcript> --template agent|email|piazza|teams|linkedin|plain --lang zh|en`
//! replaces `--wav`; add `--switch-lang zh|en` to also run the output-language switch call on the clean text.
//! Cloud needs OPENAI_API_KEY in the environment (never printed). Local expects llama-server
//! instances already running at --asr-url / --llm-url.
//! WAV only (16 kHz mono PCM16); convert other formats beforehand.

use std::path::{Path, PathBuf};
use std::time::Instant;

use std::sync::{Arc, Mutex};

use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use vprompt_core::client::Result as ClientResult;
use vprompt_core::prompt::struct_prompt::ChatMessage;
use tokio::sync::mpsc;
use vprompt_core::client::chat_stream::{ChatStream, LlamaChat, OpenAiChat};
use vprompt_core::client::llama_asr::LlamaAsr;
use vprompt_core::client::openai_asr::{Asr, OpenAiAsr};
use vprompt_core::context::claude::read_claude_session;
use vprompt_core::context::git::git_context;
use vprompt_core::context::project_vocab::extract_project_vocab;
use vprompt_core::pipeline::{CapturedContext, PipelineEvent, TemplateJob, Utterance, generate_output, run};
use vprompt_core::template::builtin_instructions;
use vprompt_core::prompt::lang::Lang;

// Same values as the app's cloud defaults (src-tauri/src/backend.rs).
const CLOUD_ASR_MODEL: &str = "gpt-4o-transcribe";
const CLOUD_LLM_MODEL: &str = "gpt-6-luna";
const CLOUD_REASONING: &str = "none";

/// Wraps a chat client and records the raw streamed output and any stream error (for fallback diagnosis).
struct Recording {
    inner: Box<dyn ChatStream>,
    log: Arc<Mutex<(String, Vec<String>)>>,
    /// Where to write the request messages and schema (prompt experiments), if anywhere.
    prompt_out: Option<String>,
}

#[async_trait::async_trait]
impl ChatStream for Recording {
    async fn stream(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        text_chars: usize,
    ) -> ClientResult<BoxStream<'static, ClientResult<String>>> {
        let log = self.log.clone();
        if let Some(p) = &self.prompt_out {
            let msgs: Vec<Value> = messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect();
            let d = json!({"messages": msgs, "schema": schema, "text_chars": text_chars});
            std::fs::write(p, serde_json::to_string_pretty(&d).unwrap()).expect("write prompt-out");
        }
        let inner = self.inner.stream(messages, schema, text_chars).await;
        match inner {
            Err(e) => {
                log.lock().unwrap().1.push(format!("start error: {e}"));
                Err(e)
            }
            Ok(s) => Ok(s
                .map(move |item| {
                    match &item {
                        Ok(c) => log.lock().unwrap().0.push_str(c),
                        Err(e) => log.lock().unwrap().1.push(format!("stream error: {e}")),
                    }
                    item
                })
                .boxed()),
        }
    }
}

/// Returns a fixed transcript (template tests without audio).
struct TextAsr(String);

#[async_trait::async_trait]
impl Asr for TextAsr {
    async fn transcribe(&self, _wav: &[u8], _hotwords: &[String]) -> ClientResult<String> {
        Ok(self.0.clone())
    }
}

/// Wraps an ASR client and records the hotwords it was given and the raw transcript (before rules/matcher).
struct RecordingAsr {
    inner: Box<dyn Asr>,
    log: Arc<Mutex<(Vec<String>, String)>>,
}

#[async_trait::async_trait]
impl Asr for RecordingAsr {
    async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> ClientResult<String> {
        let r = self.inner.transcribe(wav, hotwords).await;
        let mut g = self.log.lock().unwrap();
        g.0 = hotwords.to_vec();
        if let Ok(t) = &r {
            g.1 = t.clone();
        }
        r
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// Research-style recall: case-insensitive substring of each name.
fn hits(names: &[String], text: &str) -> Vec<String> {
    let t = text.to_lowercase();
    names.iter().filter(|n| t.contains(&n.to_lowercase())).cloned().collect()
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text_in = arg(&args, "--text");
    let wav_path = arg(&args, "--wav");
    assert!(wav_path.is_some() || text_in.is_some(), "--wav or --text required");
    let mode = arg(&args, "--mode").expect("--mode cloud|local required");
    let cloud = match mode.as_str() {
        "cloud" => true,
        "local" => false,
        _ => panic!("--mode must be cloud or local"),
    };
    let wav = match &wav_path {
        Some(p) => std::fs::read(p).expect("read wav"),
        None => b"RIFF".to_vec(),
    };
    assert!(wav.starts_with(b"RIFF"), "run_clip takes WAV input only");

    let session = arg(&args, "--session").map(|p| read_claude_session(Path::new(&p), 200));
    let repo = arg(&args, "--repo").map(PathBuf::from);
    let git = repo.as_deref().map(git_context);
    let project_vocab = repo.as_deref().map(|r| extract_project_vocab(r, 150)).unwrap_or_default();
    let terminal = arg(&args, "--terminal").map(|p| std::fs::read_to_string(p).expect("read terminal")).unwrap_or_default();
    let names: Vec<String> = arg(&args, "--names")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let context = if session.is_some() || git.is_some() || !terminal.trim().is_empty() {
        Some(CapturedContext { session, git, terminal, project_vocab, label: String::new() })
    } else {
        None
    };

    let (asr, llm): (Box<dyn Asr>, Box<dyn ChatStream>) = if cloud {
        let key = std::env::var("OPENAI_API_KEY").expect("OPENAI_API_KEY not set");
        let base = "https://api.openai.com";
        (
            Box::new(OpenAiAsr::new(base, key.clone(), CLOUD_ASR_MODEL)),
            Box::new(OpenAiChat::new(base, key, CLOUD_LLM_MODEL, CLOUD_REASONING)),
        )
    } else {
        let a = arg(&args, "--asr-url").expect("--asr-url required for local");
        let l = arg(&args, "--llm-url").expect("--llm-url required for local");
        (Box::new(LlamaAsr::new(a)), Box::new(LlamaChat::new(l)))
    };

    let asr: Box<dyn Asr> = match &text_in {
        Some(t) => Box::new(TextAsr(t.clone())),
        None => asr,
    };
    let asr_log = Arc::new(Mutex::new((Vec::new(), String::new())));
    let asr: Box<dyn Asr> = Box::new(RecordingAsr { inner: asr, log: asr_log.clone() });
    let rec_log = Arc::new(Mutex::new((String::new(), Vec::new())));
    let llm: Box<dyn ChatStream> = Box::new(Recording { inner: llm, log: rec_log.clone(), prompt_out: arg(&args, "--prompt-out") });
    // Local runs emulate the app's GpuSmall tier (the 6 GB test machine).
    let local_turn_chars = if cloud {
        vprompt_core::context::vocab::TURN_CHARS
    } else {
        vprompt_core::context::vocab::LOCAL_TURN_CHARS
    };
    let lang = match arg(&args, "--lang").as_deref() {
        Some("en") => Lang::En,
        _ => Lang::Zh,
    };
    let tpl_id = arg(&args, "--template").unwrap_or_else(|| "agent".into());
    let instructions: Option<String> = builtin_instructions(&tpl_id).map(str::to_string);
    let template = if tpl_id == "agent" {
        None
    } else {
        Some(TemplateJob { id: tpl_id.clone(), instructions: instructions.clone(), lang: Some(lang) })
    };
    let u = Utterance { wav, context, lang, cloud, local_turn_chars, template };
    let (tx, mut rx) = mpsc::channel(256);
    let t0 = Instant::now(); // "release": the WAV is loaded, the pipeline starts now
    let producer = run(u, asr.as_ref(), llm.as_ref(), tx);
    let consumer = async {
        let (mut transcript, mut clean, mut failed) = (String::new(), String::new(), None);
        let (mut t_transcript, mut t_clean, mut t_done) = (None, None, None);
        let mut done = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                PipelineEvent::Transcript(t) => {
                    transcript = t;
                    t_transcript = Some(t0.elapsed().as_secs_f64());
                }
                PipelineEvent::CleanDone(c) => {
                    clean = c;
                    t_clean = Some(t0.elapsed().as_secs_f64());
                }
                PipelineEvent::Done(o) => {
                    t_done = Some(t0.elapsed().as_secs_f64());
                    done = Some(o);
                }
                PipelineEvent::Failed(e) => failed = Some(e),
                _ => {}
            }
        }
        (transcript, clean, failed, t_transcript, t_clean, t_done, done)
    };
    let ((), (transcript, clean, failed, t_tr, t_clean, t_done, done)) = tokio::join!(producer, consumer);

    let (structured, refs, fallback, final_clean) = match &done {
        Some(o) => (
            o.structured.clone(),
            o.refs.iter().map(|r| format!("{:?}: {}", r.source, r.text)).collect::<Vec<_>>(),
            o.fallback.as_ref().map(|f| format!("{f:?}")),
            o.clean.clone(),
        ),
        None => (String::new(), vec![], None, String::new()),
    };
    // The clean text the user sees is the Done one (post-checked); CleanDone is the streamed one.
    let clean_shown = if final_clean.is_empty() { clean.clone() } else { final_clean };
    let (hotwords_sent, raw_asr) = asr_log.lock().unwrap().clone();
    let switched = match (arg(&args, "--switch-lang"), instructions.as_deref()) {
        (Some(l), Some(ins)) => {
            let l = if l == "en" { Lang::En } else { Lang::Zh };
            let t1 = Instant::now();
            let r = generate_output(&clean_shown, l, ins, llm.as_ref()).await;
            Some(json!({"lang": format!("{l:?}"), "result": r.clone().unwrap_or_default(), "error": r.err(), "secs": t1.elapsed().as_secs_f64()}))
        }
        _ => None,
    };
    let summary = json!({
        "template": tpl_id,
        "switched": switched,
        "mode": mode,
        "raw_asr": raw_asr,
        "hotwords": hotwords_sent,
        "hits_raw_asr": hits(&names, &raw_asr),
        "llm_raw": rec_log.lock().unwrap().0.clone(),
        "llm_errors": rec_log.lock().unwrap().1.clone(),
        "transcript": transcript,
        "clean_streamed": clean,
        "clean": clean_shown,
        "structured": structured,
        "refs": refs,
        "fallback": fallback,
        "suspect": done.as_ref().map(|o| o.suspect).unwrap_or(false),
        "additions": done.as_ref().map(|o| o.additions.clone()).unwrap_or_default(),
        "drops": done.as_ref().map(|o| o.drops.clone()).unwrap_or_default(),
        "failed": failed,
        "t_transcript": t_tr,
        "t_clean_done": t_clean,
        "t_done": t_done,
        "names": names,
        "hits_transcript": hits(&names, &transcript),
        "hits_clean": hits(&names, &clean_shown),
    });
    if let (Some(p), Some(f)) = (arg(&args, "--raw-out"), summary["fallback"].as_str()) {
        // Fallback diagnosis: raw model output and stream errors (no request data, no key).
        let (raw, errs) = rec_log.lock().unwrap().clone();
        let d = json!({"fallback": f, "raw_len": raw.chars().count(), "raw": raw, "errors": errs});
        std::fs::write(p, serde_json::to_string_pretty(&d).unwrap()).expect("write raw-out");
    }
    let text = serde_json::to_string_pretty(&summary).unwrap();
    if let Some(out) = arg(&args, "--out") {
        std::fs::write(out, &text).expect("write out");
    }
    println!("{text}");
}
