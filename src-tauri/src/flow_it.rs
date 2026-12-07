//! Integration tests (ignored by default): the real controller, context source and
//! backend (cloud or local), with a WAV file instead of the microphone.
//!
//! Cloud: `OPENAI_API_KEY` in the environment (read by a test-only credential
//! store; nothing is written to Credential Manager). Local: dev model paths.
//! WAV: `VPROMPT_IT_WAV`, default `E:\项目\vText\test-audio\s05.wav`.
//! Local models folder: `VPROMPT_IT_MODELS` (else the dev fallback paths).
//!
//! cargo test -p vprompt --lib flow_it -- --ignored --nocapture --test-threads 1

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use vprompt_core::pipeline::PipelineEvent;

use crate::backend::{AppBackend, LocalRuntime, OPENAI_BASE};
use crate::capture::AppContext;
use crate::flow::tests::{FakeChatReader, FakeClip, FakeField, FakeFocus, FakeSelection, describe};
use crate::flow::{AudioSource, Controller, Deps, SystemClock, Ui};
use crate::overlay::{UiEvent, Version, pipeline_kind};
use crate::platform::{Captured, Credentials, PlatformError};
use crate::settings::{Mode, Settings};

/// Plays a WAV file as the "recording".
struct WavRecorder {
    samples: Vec<f32>,
    rate: u32,
    channels: u16,
}

impl WavRecorder {
    fn open(p: &PathBuf) -> Self {
        let mut r = hound::WavReader::open(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let spec = r.spec();
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>().map(|s| s.unwrap() as f32 / max).collect()
            }
            hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
        };
        Self { samples, rate: spec.sample_rate, channels: spec.channels }
    }
    fn secs(&self) -> f32 {
        self.samples.len() as f32 / (self.rate as f32 * self.channels.max(1) as f32)
    }
}

impl AudioSource for WavRecorder {
    fn start(&self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&self) -> Result<Captured, String> {
        Ok(Captured { samples: self.samples.clone(), rate: self.rate, channels: self.channels })
    }
    fn level(&self) -> f32 {
        0.1
    }
}

/// API key from the environment only; never printed.
struct EnvCredentials;
impl Credentials for EnvCredentials {
    fn get(&self) -> crate::platform::Result<Option<String>> {
        Ok(std::env::var("OPENAI_API_KEY").ok().filter(|k| !k.is_empty()))
    }
    fn set(&self, _key: &str) -> crate::platform::Result<()> {
        Err(PlatformError("read-only".into()))
    }
    fn delete(&self) -> crate::platform::Result<()> {
        Ok(())
    }
}

struct NoTerminal;
impl crate::platform::TerminalReader for NoTerminal {
    fn foreground_terminal_text(&self, _max_lines: usize) -> Option<String> {
        None
    }
}

/// Records events with their time.
struct TimedUi {
    log: Mutex<Vec<(Instant, UiEvent)>>,
}
impl Ui for TimedUi {
    fn emit(&self, ev: UiEvent) {
        self.log.lock().unwrap().push((Instant::now(), ev));
    }
    fn show_overlay(&self, _focus: bool) {}
    fn hide_overlay(&self) {}
}

fn wav_path() -> PathBuf {
    std::env::var_os("VPROMPT_IT_WAV")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"E:\项目\vText\test-audio\s05.wav"))
}

fn short(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n { format!("{}…", one.chars().take(n).collect::<String>()) } else { one }
}

async fn drive(mode: Mode, timeout: Duration) {
    let rec = Arc::new(WavRecorder::open(&wav_path()));
    let mut s = Settings::default();
    s.mode = mode;
    let models = std::env::var_os("VPROMPT_IT_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("vprompt-it-models-unused"));
    let local = Arc::new(LocalRuntime::new(models));
    let backend = Arc::new(AppBackend {
        settings: Arc::new(RwLock::new(s)),
        creds: Arc::new(EnvCredentials),
        local: local.clone(),
        openai_base: OPENAI_BASE.into(),
    });
    let ui = Arc::new(TimedUi { log: Mutex::new(vec![]) });
    let clip = Arc::new(FakeClip::default());
    let clock = Arc::new(SystemClock);
    let c = Controller::new(
        Deps {
            recorder: rec.clone(),
            context: Arc::new(AppContext::new(
                Arc::new(NoTerminal),
                clock.clone(),
                Arc::new(|| None),
            )),
            backend,
            ui: ui.clone(),
            clock,
            clipboard: clip.clone(),
            focus: Arc::new(FakeFocus::default()),
            chat: Arc::new(FakeChatReader::default()),
            selection: Arc::new(FakeSelection::default()),
            field: Arc::new(FakeField::new("", 0)),
        },
        tokio::runtime::Handle::current(),
    );
    // The app turns the hotkey on once onboarding is finished.
    c.set_hotkey_enabled(true);
    println!("wav {} ({:.1}s), mode {mode:?}", wav_path().display(), rec.secs());

    let c2 = c.clone();
    tokio::task::spawn_blocking(move || c2.press()).await.unwrap();
    let c2 = c.clone();
    tokio::task::spawn_blocking(move || c2.record_start()).await.unwrap().unwrap();
    // Hold like a user would (also lets the context capture finish in parallel).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let released = Instant::now();
    let c2 = c.clone();
    tokio::task::spawn_blocking(move || c2.release()).await.unwrap();

    let start = Instant::now();
    let finished = || {
        ui.log.lock().unwrap().iter().any(|(_, e)| {
            matches!(e, UiEvent::Pipeline(PipelineEvent::Done(_)) | UiEvent::Pipeline(PipelineEvent::Failed(_)))
        })
    };
    while !finished() && start.elapsed() < timeout {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Event sequence with timings; consecutive partials collapsed.
    let log = ui.log.lock().unwrap().clone();
    let mut last = String::new();
    let mut partials = 0;
    println!("--- events (ms since release; negative = before release) ---");
    for (t, e) in &log {
        let d = describe(e);
        if d == last && d.ends_with("Partial") {
            partials += 1;
            continue;
        }
        if partials > 0 {
            println!("        (+{partials} more {last})");
            partials = 0;
        }
        let detail = match e {
            UiEvent::Session(s) => format!(" agent={:?} label={:?}", s.agent, short(&s.label, 40)),
            UiEvent::Status { key, message } => format!(" {key} {}", short(message, 80)),
            UiEvent::Pipeline(p) => match p {
                PipelineEvent::Transcript(t) | PipelineEvent::CleanDone(t) => format!(" {:?}", short(t, 80)),
                PipelineEvent::Failed(m) => format!(" {}", short(m, 200)),
                PipelineEvent::Done(o) => format!(
                    " template={} fallback={:?} refs={} clean={:?}",
                    o.template,
                    o.fallback.map(|f| f.as_str()),
                    o.refs.len(),
                    short(&o.clean, 60)
                ),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let ms = if *t >= released {
            t.duration_since(released).as_millis() as i64
        } else {
            -(released.duration_since(*t).as_millis() as i64)
        };
        println!("{ms:>7} {d}{detail}");
        last = d;
    }
    if partials > 0 {
        println!("        (+{partials} more {last})");
    }

    let last_pipeline = log.iter().rev().find_map(|(_, e)| match e {
        UiEvent::Pipeline(p) => Some(p.clone()),
        _ => None,
    });
    let out = match last_pipeline {
        Some(PipelineEvent::Done(o)) => o,
        other => {
            local.stop();
            panic!("did not end in Done: {:?}", other.map(|p| pipeline_kind(&p)));
        }
    };
    assert!(!out.clean.trim().is_empty(), "empty clean text");
    println!("--- clean ---\n{}\n--- structured ---\n{}", out.clean, out.structured);

    let c2 = c.clone();
    tokio::task::spawn_blocking(move || c2.choose(Version::Structured)).await.unwrap().unwrap();
    let copied = clip.text.lock().unwrap().clone().unwrap();
    assert!(!copied.trim().is_empty());
    assert!(ui.log.lock().unwrap().iter().any(|(_, e)| matches!(e, UiEvent::Copied { .. })));
    local.stop();
    assert!(!local.running());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn wav_press_release_cloud() {
    assert!(std::env::var("OPENAI_API_KEY").is_ok_and(|k| !k.is_empty()), "OPENAI_API_KEY not set");
    drive(Mode::Cloud, Duration::from_secs(90)).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn wav_press_release_local() {
    // Servers start lazily on press (warm-up) and may take up to 120 s each.
    drive(Mode::Local, Duration::from_secs(300)).await;
}
