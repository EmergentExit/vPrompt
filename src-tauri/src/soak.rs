//! Soak test with real llama-servers through the app's `LocalRuntime` (start args, crash
//! detection and restart). Ignored by default; run with
//! `VPROMPT_SOAK_META=<meta.json> cargo test -p vprompt --lib soak -- --ignored --nocapture`.
//!
//! `meta.json` maps clip ids (`s01`..) to `{session, repo, terminal, names}` (the e2e fixtures).
//! Env: `VPROMPT_SOAK_PASSES` (default 5), `VPROMPT_SOAK_WAV_DIR` (default `E:\项目\vText\test-audio`),
//! `VPROMPT_SOAK_KILL_EVERY` (kill the LLM server every N utterances, 0 = never),
//! `VPROMPT_SOAK_KILL_DURING` (1: kill it 0.3 s into the utterance instead of between utterances),
//! `VPROMPT_SOAK_OUT` (JSON lines, one per utterance).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use vprompt_core::client::chat_stream::LlamaChat;
use vprompt_core::client::llama_asr::LlamaAsr;
use vprompt_core::context::claude::read_claude_session;
use vprompt_core::context::git::git_context;
use vprompt_core::context::project_vocab::extract_project_vocab;
use vprompt_core::pipeline::{CapturedContext, PipelineEvent, Utterance, run};
use vprompt_core::prompt::lang::Lang;

use crate::backend::LocalRuntime;
use crate::local::models::ModelUrls;

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

fn context_of(m: &Value) -> CapturedContext {
    let repo = PathBuf::from(m["repo"].as_str().unwrap());
    let terminal = match m["terminal"].as_str() {
        Some(t) if !t.is_empty() => std::fs::read_to_string(t).unwrap(),
        _ => String::new(),
    };
    CapturedContext {
        session: Some(read_claude_session(Path::new(m["session"].as_str().unwrap()), 200)),
        git: Some(git_context(&repo)),
        terminal,
        project_vocab: extract_project_vocab(&repo, 150),
        label: String::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn soak_real_servers() {
    let Ok(meta_path) = std::env::var("VPROMPT_SOAK_META") else { return };
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(meta_path).unwrap()).unwrap();
    let passes: usize = env_or("VPROMPT_SOAK_PASSES", "5").parse().unwrap();
    let wav_dir = PathBuf::from(env_or("VPROMPT_SOAK_WAV_DIR", r"E:\项目\vText\test-audio"));
    let kill_every: usize = env_or("VPROMPT_SOAK_KILL_EVERY", "0").parse().unwrap();
    let kill_during = env_or("VPROMPT_SOAK_KILL_DURING", "0") == "1";
    let mut out = std::env::var("VPROMPT_SOAK_OUT").ok().map(|p| std::fs::File::create(p).unwrap());

    let models = tempfile::tempdir().unwrap();
    let rt = Arc::new(LocalRuntime::new(models.path().to_path_buf()));
    let ui = Arc::new(crate::flow::tests::FakeUi::default());
    let clips: Vec<(String, Value)> = meta.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let contexts: Vec<CapturedContext> = clips.iter().map(|(_, m)| context_of(m)).collect();
    let (mut n, mut failed, mut fallbacks) = (0usize, 0usize, 0usize);
    for pass in 0..passes {
        for ((clip, m), ctx) in clips.iter().zip(&contexts) {
            n += 1;
            let kill_now = kill_every > 0 && n % kill_every == 0;
            if kill_now && !kill_during {
                rt.kill_llm_for_test();
            }
            let t0 = Instant::now();
            let urls = rt.ensure(ModelUrls::default(), ui.clone(), Lang::Zh).await;
            let t_ready = t0.elapsed().as_secs_f64();
            let mut row = json!({"n": n, "pass": pass + 1, "clip": clip, "killed": kill_now, "kill_during": kill_during && kill_now, "t_ready": t_ready});
            match urls {
                Err(e) => {
                    failed += 1;
                    row["error"] = json!(format!("start: {e}"));
                }
                Ok(u) => {
                    if kill_now && kill_during {
                        let rt2 = rt.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            rt2.kill_llm_for_test();
                        });
                    }
                    let wav = std::fs::read(wav_dir.join(format!("{clip}.wav"))).unwrap();
                    let (asr, llm) = (LlamaAsr::new(u.asr), LlamaChat::new(u.llm));
                    let utt = Utterance {
                        wav,
                        context: Some(ctx.clone()),
                        lang: Lang::Zh,
                        cloud: false,
                        local_turn_chars: crate::local::hardware::context_turn_chars(rt.tier()),
                        template: None,
                    };
                    let (tx, mut rx) = mpsc::channel(256);
                    let t1 = Instant::now();
                    let producer = run(utt, &asr, &llm, tx);
                    let consumer = async {
                        let (mut t_clean, mut done, mut fail) = (None, None, None);
                        while let Some(ev) = rx.recv().await {
                            match ev {
                                PipelineEvent::CleanDone(_) => t_clean = Some(t1.elapsed().as_secs_f64()),
                                PipelineEvent::Done(o) => done = Some((o, t1.elapsed().as_secs_f64())),
                                PipelineEvent::Failed(e) => fail = Some(e),
                                _ => {}
                            }
                        }
                        (t_clean, done, fail)
                    };
                    let ((), (t_clean, done, fail)) = tokio::join!(producer, consumer);
                    row["t_clean"] = json!(t_clean);
                    if let Some(e) = fail {
                        failed += 1;
                        row["error"] = json!(e);
                    }
                    if let Some((o, t)) = done {
                        row["t_done"] = json!(t);
                        row["fallback"] = json!(o.fallback.map(|f| f.as_str()));
                        row["suspect"] = json!(o.suspect);
                        let names: Vec<&str> = m["names"].as_str().unwrap().split(',').collect();
                        let lc = o.clean.to_lowercase();
                        row["hits"] = json!(names.iter().filter(|x| lc.contains(&x.to_lowercase())).count());
                        if o.fallback.is_some() {
                            fallbacks += 1;
                        }
                    }
                }
            }
            println!("{row}");
            if let Some(f) = out.as_mut() {
                writeln!(f, "{row}").unwrap();
            }
        }
    }
    println!("soak: {n} utterances, {failed} failed, {fallbacks} fallbacks");
    rt.stop();
}
