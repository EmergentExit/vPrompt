//! End-to-end check: run one WAV through `pipeline::run` with real clients.
//!
//! Usage: run_clip --wav <file.wav> --mode cloud|local [--session <jsonl>] [--repo <dir>]
//!                 [--terminal <file>] [--names "a,b,c"] [--out <json>] [--asr-url U --llm-url U]
//! Cloud needs OPENAI_API_KEY in the environment (never printed). Local expects llama-server
//! instances already running at --asr-url / --llm-url.
//! WAV only (16 kHz mono PCM16); convert other formats beforehand.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use tokio::sync::mpsc;
use vtext_core::client::chat_stream::{ChatStream, LlamaChat, OpenAiChat};
use vtext_core::client::llama_asr::LlamaAsr;
use vtext_core::client::openai_asr::{Asr, OpenAiAsr};
use vtext_core::context::claude::read_claude_session;
use vtext_core::context::git::git_context;
use vtext_core::context::project_vocab::extract_project_vocab;
use vtext_core::pipeline::{CapturedContext, PipelineEvent, Utterance, run};
use vtext_core::prompt::lang::Lang;

// Same values as the app's cloud defaults (src-tauri/src/backend.rs).
const CLOUD_ASR_MODEL: &str = "gpt-4o-transcribe";
const CLOUD_LLM_MODEL: &str = "gpt-6-luna";
const CLOUD_REASONING: &str = "none";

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
    let wav_path = arg(&args, "--wav").expect("--wav required");
    let mode = arg(&args, "--mode").expect("--mode cloud|local required");
    let cloud = match mode.as_str() {
        "cloud" => true,
        "local" => false,
        _ => panic!("--mode must be cloud or local"),
    };
    let wav = std::fs::read(&wav_path).expect("read wav");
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

    let u = Utterance { wav, context, lang: Lang::Zh, cloud };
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
    let summary = json!({
        "mode": mode,
        "transcript": transcript,
        "clean_streamed": clean,
        "clean": clean_shown,
        "structured": structured,
        "refs": refs,
        "fallback": fallback,
        "failed": failed,
        "t_transcript": t_tr,
        "t_clean_done": t_clean,
        "t_done": t_done,
        "names": names,
        "hits_transcript": hits(&names, &transcript),
        "hits_clean": hits(&names, &clean_shown),
    });
    let text = serde_json::to_string_pretty(&summary).unwrap();
    if let Some(out) = arg(&args, "--out") {
        std::fs::write(out, &text).expect("write out");
    }
    println!("{text}");
}
