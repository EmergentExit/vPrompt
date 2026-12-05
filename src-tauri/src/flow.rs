//! Hold-to-talk controller: press/release/choose/cancel state machine with injected
//! recorder, context source, backend, UI and clock (so it runs without hardware).
//!
//! Every utterance gets a sequence number (`seq`). A new press bumps it and aborts the
//! running utterance task; anything still running for an older sequence number is
//! ignored (its UI events are dropped).

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use vprompt_core::check::output::StructOut;
use vprompt_core::client::chat_stream::ChatStream;
use vprompt_core::client::openai_asr::Asr;
use vprompt_core::context::claude::SessionContext;
use vprompt_core::context::current::{SessionRef, pick_current};
use vprompt_core::context::git::GitContext;
use vprompt_core::edit::{CleanSync, StructuredSync, sync_after_clean_edit, sync_after_structured_edit};
use vprompt_core::pipeline::{self, CapturedContext, PipelineEvent, TemplateJob, Utterance};
use vprompt_core::prompt::lang::Lang;
use vprompt_core::template::{self as tpl, DetectedBy};

use crate::audio_proc::{TARGET_RATE, boost_quiet, encode_wav, to_mono_16k, too_short, trim_silence};
use crate::overlay::{self, PasteOutcome, Phase, SessionInfo, UiEvent, Version, copy_text};
use crate::platform::{Captured, ChatReader, Clipboard, Focus, TextField, WindowHandle};
use crate::settings::CustomTemplate;

/// Presses shorter than this are ignored (no API call).
pub const MIN_HOLD: Duration = Duration::from_millis(300);
/// Holding longer than this stops the recording as if released (caps memory).
pub const MAX_HOLD: Duration = Duration::from_secs(180);
/// After release, wait at most this long for the context capture.
pub const CONTEXT_GRACE: Duration = Duration::from_millis(300);
/// A manual session pick waits longer for its context (the user asked for it).
pub const PICK_CONTEXT_WAIT: Duration = Duration::from_secs(5);
/// The overlay stays up this long after "copied".
pub const HIDE_AFTER_COPY: Duration = Duration::from_millis(600);
/// The onboarding mic test is stopped after this long, even if the window stays open.
pub const MIC_TEST_MAX: Duration = Duration::from_secs(30);

// ---- injected dependencies ----

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
    fn wall(&self) -> SystemTime;
}

pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wall(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Recorder seen from the controller (Send + Sync; the real one proxies to a
/// dedicated thread that owns the non-Send cpal stream).
pub trait AudioSource: Send + Sync {
    fn start(&self) -> Result<(), String>;
    /// Level meter only, no sample buffering (onboarding mic test).
    fn start_level_only(&self) -> Result<(), String> {
        self.start()
    }
    fn stop(&self) -> Result<Captured, String>;
    fn level(&self) -> f32;
}

/// Blocking context readers; called on a blocking thread while the user speaks.
pub trait ContextSource: Send + Sync {
    /// Terminal text ("" when none). `target` None: the foreground window (read
    /// first, while it is still in front); Some: that window (the foreground is
    /// our own overlay/settings window).
    fn terminal_text(&self, target: Option<WindowHandle>) -> String;
    fn sessions(&self, now: SystemTime) -> Vec<SessionRef>;
    // The three parts below run in parallel; each one is used as soon as it is
    // ready, and whatever is missing at the deadline is left out.
    /// The session transcript.
    fn session(&self, s: &SessionRef) -> Option<SessionContext>;
    /// Uncommitted changes in the session's cwd.
    fn git(&self, s: &SessionRef) -> Option<GitContext>;
    /// Project vocab of the session's cwd.
    fn project_vocab(&self, s: &SessionRef) -> Vec<String>;
    /// Hotwords for non-agent templates: the personal / project vocabulary only
    /// (no session, terminal or git is read).
    fn personal_vocab(&self) -> Vec<String> {
        Vec::new()
    }
}

pub struct Clients {
    pub asr: Arc<dyn Asr>,
    pub llm: Arc<dyn ChatStream>,
    /// True when audio and text leave the machine (context gets redacted).
    pub cloud: bool,
    /// Chars of each recent agent turn in the local prompt (see `Utterance::local_turn_chars`).
    pub local_turn_chars: usize,
    /// "cloud" | "gpu" | "gpu_small" | "cpu": for the per-utterance log line.
    pub tier: &'static str,
}

#[async_trait]
pub trait Backend: Send + Sync {
    /// Output language for the next utterance.
    fn lang(&self) -> Lang;
    /// Clients for the current mode. May start local servers (reports status on `ui`).
    async fn clients(&self, ui: Arc<dyn Ui>) -> Result<Clients, String>;
    /// Called on press: lets a backend start slow resources early. Must not block.
    fn warm_up(&self, _ui: Arc<dyn Ui>) {}
    /// User templates from Settings (matched before the built-ins).
    /// The reply hotkey as configured (shown in the "select the message first" hint).
    fn reply_hotkey(&self) -> String {
        crate::settings::DEFAULT_REPLY_HOTKEY.to_string()
    }
    fn custom_templates(&self) -> Vec<CustomTemplate> {
        Vec::new()
    }
}

pub trait Ui: Send + Sync {
    fn emit(&self, ev: UiEvent);
    fn show_overlay(&self, focus: bool);
    fn hide_overlay(&self);
    /// True when `h` is one of the app's own windows (overlay, settings).
    /// Shows the overlay in its reply-assistant size.
    fn show_reply_overlay(&self, focus: bool) {
        self.show_overlay(focus);
    }
    fn owns_window(&self, _h: WindowHandle) -> bool {
        false
    }
}

pub struct Deps {
    pub recorder: Arc<dyn AudioSource>,
    pub context: Arc<dyn ContextSource>,
    pub backend: Arc<dyn Backend>,
    pub ui: Arc<dyn Ui>,
    pub clock: Arc<dyn Clock>,
    pub clipboard: Arc<dyn Clipboard + Send + Sync>,
    pub focus: Arc<dyn Focus + Send + Sync>,
    /// Teams conversation reader (reply assistant).
    pub chat: Arc<dyn ChatReader + Send + Sync>,
    /// Current text selection via Ctrl+C, clipboard restored (reply assistant fallback).
    pub selection: Arc<dyn SelectionSource>,
    /// The focused text field (insert-first dictation and its replacement).
    pub field: Arc<dyn TextField + Send + Sync>,
}

/// The foreground window's selected text (blocking; restores the clipboard).
pub trait SelectionSource: Send + Sync {
    /// Ctrl+C goes only to `target` (None when it is no longer in front).
    fn copy_selection(&self, target: WindowHandle) -> Option<String>;
}

#[path = "reply_flow.rs"]
mod reply_flow;
pub use reply_flow::ReplyState;
#[cfg(debug_assertions)]
pub use reply_flow::Stage as ReplyStage;

// ---- state ----

/// Context collected so far for one utterance; parts land independently.
#[derive(Default)]
struct Capture {
    /// Terminal text and the current session, once known.
    base: Option<(String, Option<SessionRef>)>,
    session: Option<SessionContext>,
    git: Option<GitContext>,
    vocab: Vec<String>,
    /// Parts (session, git, vocab) still being read.
    pending: usize,
    /// Non-agent template: only the personal / project vocabulary is captured.
    vocab_only: bool,
}

enum Part {
    Session(Option<SessionContext>),
    Git(Option<GitContext>),
    Vocab(Vec<String>),
}

impl Capture {
    fn complete(&self) -> bool {
        self.base.is_some() && self.pending == 0
    }

    fn apply(&mut self, p: Part) {
        match p {
            Part::Session(s) => self.session = s,
            Part::Git(g) => self.git = g,
            Part::Vocab(v) => self.vocab = v,
        }
        self.pending = self.pending.saturating_sub(1);
    }

    /// The context from whatever parts are ready. None when there is nothing at all.
    fn context(&self) -> Option<CapturedContext> {
        let (terminal, current) = self.base.as_ref()?;
        if self.vocab_only {
            return (!self.vocab.is_empty())
                .then(|| CapturedContext { project_vocab: self.vocab.clone(), ..Default::default() });
        }
        if current.is_none() && terminal.trim().is_empty() {
            return None;
        }
        Some(CapturedContext {
            session: self.session.clone(),
            git: self.git.clone(),
            terminal: terminal.clone(),
            project_vocab: self.vocab.clone(),
            label: current.as_ref().map(|s| s.label.clone()).unwrap_or_default(),
        })
    }
}

type CaptureRx = watch::Receiver<Capture>;

#[derive(Default)]
struct Results {
    /// The clean field once the model closed it (never a partial).
    clean_done: Option<String>,
    done: Option<StructOut>,
}

/// What vPrompt typed into the user's field for the shown utterance.
#[derive(Default, Clone)]
enum Inserted {
    #[default]
    None,
    Done { target: WindowHandle, text: String, span: (usize, usize) },
}

struct State {
    seq: u64,
    phase: Phase,
    pressed_at: Instant,
    /// Foreground window at press; focus goes back there after copy / cancel.
    focus: WindowHandle,
    /// True once the overlay has taken focus.
    focus_taken: bool,
    /// The press landed in a field vPrompt may type into on its own.
    insert_ok: bool,
    /// The primary version, once typed into that field.
    inserted: Inserted,
    /// Window whose terminal the capture reads (None: the foreground window).
    term_target: Option<WindowHandle>,
    capture: Option<CaptureRx>,
    task: Option<JoinHandle<()>>,
    /// Last utterance audio (re-run on a session pick).
    audio: Option<Arc<Vec<u8>>>,
    lang: Lang,
    results: Results,
    manual: Option<(String, SystemTime)>,
    /// Hotword-fixed transcript of the shown utterance (fidelity re-checks).
    transcript: String,
    /// Context captured for it (structural edit re-structuring).
    context: Option<CapturedContext>,
    cloud: bool,
    local_turn_chars: usize,
    /// An edit is being applied; copying must not use the stale result.
    edit_busy: bool,
    /// False until onboarding finishes: global hotkey presses are ignored.
    hotkey_enabled: bool,
    /// The onboarding microphone test owns the recorder (no voice-input flow).
    mic_test: bool,
    /// Timestamps for the one-line utterance log (no text).
    released_at: Option<Instant>,
    transcript_at: Option<Instant>,
    clean_at: Option<Instant>,
    tier: &'static str,
    mic_test_started: Option<Instant>,
    /// Template of the shown utterance.
    tpl: TemplateState,
    /// Reply assistant session (independent of the dictation phase).
    reply: ReplyState,
    /// Last per-utterance log line (tests check it has no title text).
    last_line: String,
}

/// Template of one utterance. Only derived values are kept: the window title
/// itself is never stored, logged or sent.
#[derive(Debug, Clone)]
struct TemplateState {
    id: String,
    by: DetectedBy,
    /// Language the window title clearly is (non-agent templates follow the page).
    title_lang: Option<Lang>,
    /// Output language of the template column; None until known (spoken language).
    lang: Option<Lang>,
    /// The 中/EN toggle was used: keep that language across template switches.
    lang_overridden: bool,
}

impl Default for TemplateState {
    fn default() -> Self {
        Self { id: tpl::AGENT.into(), by: DetectedBy::Fallback, title_lang: None, lang: None, lang_overridden: false }
    }
}

/// What a template generates: the agent prompt (None), or a non-agent job.
/// Err for an unknown id.
fn template_job(id: &str, custom: &[CustomTemplate], lang: Option<Lang>) -> Result<Option<TemplateJob>, String> {
    if id == tpl::AGENT {
        return Ok(None);
    }
    if id == tpl::PLAIN {
        return Ok(Some(TemplateJob { id: id.into(), instructions: None, lang }));
    }
    let instructions = match tpl::builtin_instructions(id) {
        Some(i) => i.to_string(),
        None => custom.iter().find(|t| t.id == id).map(|t| t.instructions.clone()).ok_or_else(|| format!("unknown template {id:?}"))?,
    };
    Ok(Some(TemplateJob { id: id.into(), instructions: Some(instructions), lang }))
}

/// Language a user template pins (None: auto).
fn pinned_lang(id: &str, custom: &[CustomTemplate]) -> Option<Lang> {
    custom.iter().find(|t| t.id == id).and_then(|t| Lang::parse(&t.lang))
}

fn lang_str(l: Lang) -> &'static str {
    match l {
        Lang::Zh => "zh",
        Lang::En => "en",
    }
}

/// One INFO line per utterance, with no transcript/clean text:
/// asr_ms = release→Transcript, clean_ms = Transcript→CleanDone ("na" if the
/// model never closed the clean field), done_ms = release→Done.
/// `template` / `lang` / `detected_by` say which template ran; never the window title.
#[allow(clippy::too_many_arguments)]
pub(crate) fn utterance_line(
    mode: &str,
    tier: &str,
    asr_ms: u128,
    clean_ms: Option<u128>,
    done_ms: u128,
    out: &StructOut,
    template: &str,
    lang: Lang,
    detected_by: DetectedBy,
) -> String {
    let clean = clean_ms.map(|n| n.to_string()).unwrap_or_else(|| "na".into());
    format!(
        "utterance: mode={mode} tier={tier} asr_ms={asr_ms} clean_ms={clean} done_ms={done_ms} fallback={} refs={} suspect={} template={template} lang={} detected_by={}",
        out.fallback.map(|f| f.as_str()).unwrap_or("none"),
        out.refs.len(),
        out.suspect,
        lang_str(lang),
        detected_by.as_str()
    )
}

/// Clears `edit_busy` even on an error/early return (RAII).
struct EditBusy<'a>(&'a Mutex<State>);
impl Drop for EditBusy<'_> {
    fn drop(&mut self) {
        lock(self.0).edit_busy = false;
    }
}

/// Which overlay pane the user edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPane {
    Clean,
    Structured,
}

impl EditPane {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "clean" => Some(EditPane::Clean),
            "structured" => Some(EditPane::Structured),
            _ => None,
        }
    }
}

pub struct Controller {
    d: Deps,
    rt: tokio::runtime::Handle,
    /// Serializes press / release / choose / cancel / pick.
    ops: Mutex<()>,
    st: Mutex<State>,
    /// A Teams UIA read is running (it may outlive its timeout; never start two).
    uia_busy: Arc<std::sync::atomic::AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn session_info(s: Option<&SessionRef>) -> SessionInfo {
    match s {
        Some(s) => SessionInfo {
            id: Some(s.session_id.clone()),
            agent: Some(s.agent.clone()),
            label: s.label.clone(),
            cwd: Some(s.cwd.clone()),
        },
        None => SessionInfo { id: None, agent: None, label: String::new(), cwd: None },
    }
}

/// Captured audio -> 16 kHz mono WAV with silence trimmed; None when too short.
fn prepare(c: &Captured) -> Option<Vec<u8>> {
    let mut mono = to_mono_16k(c);
    if too_short(&mono, TARGET_RATE) {
        // Very quiet input (e.g. a VM microphone): boost it, then judge again.
        let (boosted, gain) = boost_quiet(&mono, TARGET_RATE)?;
        if too_short(&boosted, TARGET_RATE) {
            return None;
        }
        crate::logging::info(&format!("audio: quiet input boosted x{gain:.1}"));
        mono = boosted;
    }
    Some(encode_wav(trim_silence(&mono, TARGET_RATE), TARGET_RATE))
}

impl Controller {
    pub fn new(d: Deps, rt: tokio::runtime::Handle) -> Arc<Self> {
        let now = d.clock.now();
        Arc::new(Self {
            d,
            rt,
            ops: Mutex::new(()),
            uia_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            st: Mutex::new(State {
                seq: 0,
                phase: Phase::Idle,
                pressed_at: now,
                focus: WindowHandle::default(),
                focus_taken: false,
                insert_ok: false,
                inserted: Inserted::None,
                term_target: None,
                capture: None,
                task: None,
                audio: None,
                lang: Lang::Zh,
                results: Results::default(),
                manual: None,
                transcript: String::new(),
                context: None,
                cloud: false,
                local_turn_chars: 0,
                edit_busy: false,
                hotkey_enabled: false,
                mic_test: false,
                released_at: None,
                transcript_at: None,
                clean_at: None,
                tier: "unknown",
                mic_test_started: None,
                tpl: TemplateState::default(),
                reply: ReplyState::default(),
                last_line: String::new(),
            }),
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn phase(&self) -> Phase {
        lock(&self.st).phase
    }

    /// The last per-utterance log line.
    #[cfg(test)]
    pub fn last_utterance_line(&self) -> String {
        lock(&self.st).last_line.clone()
    }

    /// Final result of the current utterance, if it finished.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn last_result(&self) -> Option<StructOut> {
        lock(&self.st).results.done.clone()
    }

    /// The span vPrompt typed into the user's field, when it did.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn inserted_span(&self) -> Option<(usize, usize)> {
        match &lock(&self.st).inserted {
            Inserted::Done { span, .. } => Some(*span),
            Inserted::None => None,
        }
    }

    /// Types the primary version into the field at the press, when it may: the
    /// same window is in front, the field still reads, and the paste verifiably
    /// landed. Otherwise nothing changes and the overlay shows both versions.
    fn insert_primary(self: &Arc<Self>, seq: u64) {
        let _op = lock(&self.ops);
        let (text, target) = {
            let st = lock(&self.st);
            if st.seq != seq || st.phase != Phase::Processing || !st.insert_ok {
                return;
            }
            let Some(o) = st.results.done.as_ref() else { return };
            let v = Version::Preferred.resolve(o.suspect);
            (copy_text(o, v, st.tpl.lang.unwrap_or(st.lang)), st.focus)
        };
        // The picker holds focus at this point; the user's window is fine too. Any
        // other window in front means the user moved on: leave it alone.
        let front = self.d.focus.foreground();
        if front != target && !self.d.ui.owns_window(front) {
            crate::logging::info("insert: the user's window is no longer in front");
            return;
        }
        if self.d.ui.owns_window(target) {
            return;
        }
        self.d.focus.restore(target);
        let Some(sel) = self.d.field.selection(target) else { return };
        let span = (sel.0, sel.0 + crate::insert::utf16_len(&text));
        if let Err(e) = self.d.clipboard.set_text(&text) {
            crate::logging::warn(&format!("clipboard: {e}"));
            return;
        }
        let pasted = self.d.focus.paste_into(target);
        if pasted != PasteOutcome::Pasted {
            crate::logging::info(&format!("insert: {pasted:?}"));
            return;
        }
        let landed = self
            .d
            .field
            .read(target)
            .and_then(|f| crate::insert::locate(&f.text, &text, span.0))
            .is_some();
        if !landed {
            crate::logging::info("insert: the text is not in the field after the paste");
            return;
        }
        {
            let mut st = lock(&self.st);
            if st.seq != seq {
                return;
            }
            st.inserted = Inserted::Done { target, text, span };
        }
        self.d.ui.emit(UiEvent::Inserted { inserted: true });
        // The caret moved with the text: re-anchor the overlay to it.
        self.d.ui.show_overlay(true);
    }

    /// Applies a confirmed edit of one pane and syncs the other. A substitution
    /// edit is mapped directly; a structural clean edit re-runs the structuring
    /// pass. Returns the new result and whether the clean pane had no matching
    /// text (the quiet note in the UI).
    pub async fn apply_edit(&self, pane: EditPane, text: String) -> Result<(StructOut, bool), String> {
        {
            let mut st = lock(&self.st);
            if st.edit_busy {
                return Err("edit: another edit is in progress".into());
            }
            st.edit_busy = true;
        }
        let _guard = EditBusy(&self.st);
        self.apply_edit_inner(pane, text).await
    }

    async fn apply_edit_inner(&self, pane: EditPane, text: String) -> Result<(StructOut, bool), String> {
        let text = text.trim_end().to_string();
        if text.trim().is_empty() {
            return Err("edit: empty text".into());
        }
        let (seq, old, lang, context, transcript, cloud, turn_chars, tpl_id) = {
            let _op = lock(&self.ops);
            let st = lock(&self.st);
            if st.phase != Phase::Processing {
                return Err("edit: nothing on screen".into());
            }
            let old = st.results.done.clone().ok_or_else(|| "edit: result not finished".to_string())?;
            let lang = st.tpl.lang.unwrap_or(st.lang);
            (st.seq, old, lang, st.context.clone(), st.transcript.clone(), st.cloud, st.local_turn_chars, st.tpl.id.clone())
        };
        let (mut out, unmatched) = match pane {
            EditPane::Clean => match sync_after_clean_edit(&old.clean, &text, &old) {
                CleanSync::Substituted { structured, refs } => {
                    let mut o = old.clone();
                    o.clean = text;
                    o.structured = structured;
                    o.refs = refs;
                    (o, false)
                }
                CleanSync::Regenerate => {
                    // The user's edited clean is authoritative; only the template column is regenerated.
                    (self.template_column(&old, &text, &tpl_id, lang, context.as_ref()).await?, false)
                }
            },
            EditPane::Structured => match sync_after_structured_edit(&old.structured, &text, &old.clean) {
                StructuredSync::Substituted(clean) => {
                    let mut o = old.clone();
                    o.clean = clean;
                    o.structured = text;
                    (o, false)
                }
                StructuredSync::Unmappable => {
                    let mut o = old.clone();
                    o.structured = text;
                    (o, true)
                }
            },
        };
        if tpl_id == tpl::AGENT {
            // Fidelity check: agent only (other templates add greetings, a subject, ...).
            let (_, _, known, _) = pipeline::prompt_inputs(context.as_ref(), cloud, turn_chars);
            out = vprompt_core::check::output::enforce_fidelity(out, &transcript, &known);
        }
        {
            let _op = lock(&self.ops);
            let mut st = lock(&self.st);
            if st.seq != seq || st.phase != Phase::Processing {
                return Err("edit: utterance changed".into());
            }
            st.results.done = Some(out.clone());
            st.results.clean_done = Some(out.clean.clone());
        }
        Ok((out, unmatched))
    }

    /// The template column for `clean` in template `id` / `lang`: the agent's
    /// structuring pass, a non-agent output-only call, or nothing for plain.
    /// `clean` stays as given. No fidelity check here (callers apply it for agent).
    async fn template_column(
        &self,
        base: &StructOut,
        clean: &str,
        id: &str,
        lang: Lang,
        context: Option<&CapturedContext>,
    ) -> Result<StructOut, String> {
        let job = template_job(id, &self.d.backend.custom_templates(), Some(lang))?;
        let mut o = base.clone();
        o.clean = clean.to_string();
        o.refs.clear();
        o.additions.clear();
        o.drops.clear();
        o.suspect = false;
        o.fallback = None;
        match job {
            Some(TemplateJob { instructions: None, .. }) => {
                o.structured = clean.to_string();
                o.template = "none".into();
                Ok(o)
            }
            Some(TemplateJob { instructions: Some(ins), .. }) => {
                let clients = self.d.backend.clients(self.d.ui.clone()).await?;
                o.structured = pipeline::generate_output(clean, lang, &ins, clients.llm.as_ref()).await?;
                o.template = id.to_string();
                Ok(o)
            }
            None => {
                let clients = self.d.backend.clients(self.d.ui.clone()).await?;
                let (vocab, pc, _, has_ctx) =
                    pipeline::prompt_inputs(context, clients.cloud, clients.local_turn_chars);
                let mut r =
                    pipeline::restructure(clean, &vocab, lang, &pc, has_ctx, !clients.cloud, clients.llm.as_ref())
                        .await?;
                r.clean = clean.to_string();
                Ok(r)
            }
        }
    }

    /// Overlay template dropdown / 中-EN toggle: regenerates the template column of
    /// the shown utterance from the current (possibly edited) clean text.
    /// `lang` None keeps a toggled language, else uses the template's default.
    /// Copy, edits and other switches are blocked while it runs; Discard (cancel)
    /// aborts it, and a result for a replaced utterance is dropped.
    pub async fn switch_template(self: &Arc<Self>, id: String, lang: Option<Lang>) -> Result<StructOut, String> {
        let custom = self.d.backend.custom_templates();
        if !tpl::is_builtin(&id) && !custom.iter().any(|t| t.id == id) {
            return Err(format!("unknown template {id:?}"));
        }
        let (seq, old, new_lang, context, transcript, cloud, turn_chars) = {
            let _op = lock(&self.ops);
            let mut st = lock(&self.st);
            if st.phase != Phase::Processing {
                return Err("switch: nothing on screen".into());
            }
            if st.edit_busy {
                return Err("switch: an edit is in progress".into());
            }
            let old = st.results.done.clone().ok_or_else(|| "switch: result not finished".to_string())?;
            let new_lang = match lang {
                Some(l) => l,
                None if st.tpl.lang_overridden => st.tpl.lang.unwrap_or(st.lang),
                None if id == tpl::AGENT => st.lang,
                None => pinned_lang(&id, &custom)
                    .or(st.tpl.title_lang)
                    .unwrap_or_else(|| tpl::page_lang(None, &old.clean, st.lang)),
            };
            st.edit_busy = true;
            (st.seq, old, new_lang, st.context.clone(), st.transcript.clone(), st.cloud, st.local_turn_chars)
        };
        let _guard = EditBusy(&self.st);
        // The work runs as the utterance task: Discard / a new press aborts it,
        // which drops the sender and ends the wait below.
        let (otx, orx) = tokio::sync::oneshot::channel();
        let me = self.clone();
        let (id2, ctx2) = (id.clone(), context.clone());
        let h = self.rt.spawn(async move {
            let r = me.template_column(&old, &old.clean, &id2, new_lang, ctx2.as_ref()).await;
            let _ = otx.send(r);
        });
        {
            let mut st = lock(&self.st);
            if st.seq != seq || st.phase != Phase::Processing {
                h.abort();
                return Err("switch: utterance changed".into());
            }
            st.task = Some(h);
        }
        let mut out = match orx.await {
            Ok(r) => r?,
            Err(_) => return Err("switch: cancelled".into()),
        };
        if id == tpl::AGENT {
            let (_, _, known, _) = pipeline::prompt_inputs(context.as_ref(), cloud, turn_chars);
            out = vprompt_core::check::output::enforce_fidelity(out, &transcript, &known);
        }
        let ev = {
            let _op = lock(&self.ops);
            let mut st = lock(&self.st);
            if st.seq != seq || st.phase != Phase::Processing {
                // A late result for a replaced (or discarded) utterance is ignored.
                return Err("switch: utterance changed".into());
            }
            st.results.done = Some(out.clone());
            st.results.clean_done = Some(out.clean.clone());
            st.tpl.id = id.clone();
            st.tpl.lang = Some(new_lang);
            if lang.is_some() {
                st.tpl.lang_overridden = true;
            }
            UiEvent::Template { id, lang: Some(new_lang) }
        };
        if let UiEvent::Template { id, .. } = &ev {
            crate::logging::info(&format!("template switch: template={id} lang={}", lang_str(new_lang)));
        }
        self.d.ui.emit(ev);
        Ok(out)
    }

    /// Recent sessions and the id of the current one (manual pick honoured).
    pub fn sessions(&self) -> (Vec<SessionRef>, Option<String>) {
        let now = self.d.clock.wall();
        let list = self.d.context.sessions(now);
        let manual = lock(&self.st).manual.clone();
        let current = pick_current(&list, manual, now).map(|s| s.session_id);
        (list, current)
    }

    fn emit_if(&self, seq: u64, ev: UiEvent) {
        let st = lock(&self.st);
        if st.seq == seq {
            self.d.ui.emit(ev);
        }
    }

    /// Back to idle (overlay hidden) if `seq` is still current.
    fn to_idle(&self, seq: u64) {
        let mut st = lock(&self.st);
        if st.seq != seq || st.phase == Phase::Idle {
            return;
        }
        st.phase = Phase::Idle;
        if let Some(t) = st.task.take() {
            t.abort();
        }
        self.d.ui.emit(UiEvent::Phase(Phase::Idle));
        self.d.ui.hide_overlay();
    }

    /// Hotkey down.
    pub fn press(self: &Arc<Self>) {
        let _op = lock(&self.ops);
        let custom = self.d.backend.custom_templates();
        let settings_lang = self.d.backend.lang();
        let tpl_ev = {
            let mut st = lock(&self.st);
            // Inert during onboarding (and while the mic test owns the recorder).
            if !st.hotkey_enabled {
                crate::logging::info("hotkey: press ignored (onboarding not finished)");
                return;
            }
            if st.mic_test {
                crate::logging::info("hotkey: press ignored (microphone test running)");
                return;
            }
            // Reply assistant: with its edit box open the dictation key records an
            // instruction; any other reply screen gives way to normal dictation.
            match self.reply_route_press(&mut st) {
                reply_flow::Route::Instruction => {
                    drop(st);
                    self.reply_instruction_press();
                    return;
                }
                reply_flow::Route::Ignore => return,
                reply_flow::Route::Dictate => {}
            }
            if st.phase == Phase::Listening {
                return; // key repeat while Space records
            }
            // With the overlay up a press starts over: the running utterance is
            // dropped, and what it already typed into the field is taken back out.
            if let Some(t) = st.task.take() {
                t.abort();
            }
            st.seq += 1;
            if let Inserted::Done { target, span, .. } = std::mem::replace(&mut st.inserted, Inserted::None) {
                let lang = st.lang;
                drop(st);
                self.take_back(target, span, lang);
                st = lock(&self.st);
            }
            st.phase = Phase::Picking;
            st.pressed_at = self.d.clock.now();
            let fg = self.d.focus.foreground();
            let own = self.d.ui.owns_window(fg);
            crate::logging::info(&format!(
                "press -> picking (foreground {fg:?}, own window: {own}, return to {:?})",
                if own { st.focus } else { fg }
            ));
            if !(own && st.focus != WindowHandle::default()) {
                // Pressed again while our overlay (or settings) is in front: keep
                // the window the user came from.
                st.focus = fg;
            }
            // The picker takes focus (it receives Space); the terminal is read by handle.
            st.focus_taken = true;
            st.term_target = Some(st.focus);
            st.results = Results::default();
            st.inserted = Inserted::None;
            st.audio = None;
            st.capture = None;
            st.released_at = None;
            st.transcript_at = None;
            st.clean_at = None;
            // Template detection: process name and title of the window the user came
            // from, read here and dropped; only the derived id / language are kept.
            let info = self.d.focus.window_info(st.focus).unwrap_or_default();
            st.insert_ok = !own
                && !tpl::detect::is_terminal_process(&info.process)
                && self.d.field.read(st.focus).is_some();
            let found = tpl::detect(&info.process, &info.title, &crate::settings::template_rules(&custom));
            let title_lang = tpl::title_lang(&info.title);
            let lang = if found.id == tpl::AGENT {
                Some(settings_lang)
            } else {
                pinned_lang(&found.id, &custom).or(title_lang)
            };
            st.tpl = TemplateState { id: found.id, by: found.by, title_lang, lang, lang_overridden: false };
            UiEvent::Template { id: st.tpl.id.clone(), lang: st.tpl.lang }
        };
        self.d.ui.emit(UiEvent::Phase(Phase::Picking));
        self.d.ui.emit(tpl_ev);
        self.d.backend.warm_up(self.d.ui.clone());
        self.d.ui.show_overlay(true);
    }

    /// Picker: the user chose a template for the utterance about to be spoken.
    pub fn set_template(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let _op = lock(&self.ops);
        let custom = self.d.backend.custom_templates();
        let settings_lang = self.d.backend.lang();
        // Validates the id (agent / plain / built-in / custom).
        template_job(id, &custom, None)?;
        let ev = {
            let mut st = lock(&self.st);
            if st.phase != Phase::Picking {
                return Err("not picking".into());
            }
            let lang = if id == tpl::AGENT { Some(settings_lang) } else { pinned_lang(id, &custom).or(st.tpl.title_lang) };
            if st.tpl.id != id {
                st.tpl.by = DetectedBy::User;
            }
            st.tpl.id = id.to_string();
            st.tpl.lang = lang;
            st.tpl.lang_overridden = false;
            crate::logging::info(&format!("template picked: {id}"));
            UiEvent::Template { id: st.tpl.id.clone(), lang: st.tpl.lang }
        };
        self.d.ui.emit(ev);
        Ok(())
    }

    /// Space down in the picker: read the context of the window the user came
    /// from (by handle: the overlay is in front) and start recording.
    pub fn record_start(self: &Arc<Self>) -> Result<(), String> {
        let _op = lock(&self.ops);
        let (seq, manual, target) = {
            let mut st = lock(&self.st);
            if st.phase != Phase::Picking {
                return Err("not picking".into());
            }
            st.phase = Phase::Listening;
            st.pressed_at = self.d.clock.now();
            st.results = Results::default();
            st.audio = None;
            st.capture = None;
            st.released_at = None;
            st.transcript_at = None;
            st.clean_at = None;
            crate::logging::info("record start");
            (st.seq, st.manual.clone(), st.term_target)
        };
        self.d.ui.emit(UiEvent::Phase(Phase::Listening));
        let rx = self.spawn_capture(seq, manual, target);
        lock(&self.st).capture = Some(rx);
        if let Err(e) = self.d.recorder.start() {
            crate::logging::warn(&format!("recorder start failed: {e}"));
            let lang = self.d.backend.lang();
            // Back to the picker with the error shown; Esc gives the focus back.
            {
                let mut st = lock(&self.st);
                if st.seq == seq && st.phase == Phase::Listening {
                    st.phase = Phase::Picking;
                    st.capture = None;
                }
            }
            self.d.ui.emit(UiEvent::Phase(Phase::Picking));
            self.d.ui.emit(UiEvent::Error { message: overlay::mic_unavailable(lang).into() });
            return Err(format!("recorder: {e}"));
        }
        Ok(())
    }

    /// Space up (also called by `tick` after MAX_HOLD, and by the hotkey's release,
    /// which is a no-op outside Listening).
    pub fn release(self: &Arc<Self>) {
        let _op = lock(&self.ops);
        if self.reply_instruction_release() {
            return;
        }
        let (seq, held) = {
            let mut st = lock(&self.st);
            if st.phase != Phase::Listening {
                return;
            }
            st.phase = Phase::Processing;
            st.released_at = Some(self.d.clock.now());
            crate::logging::info("release");
            (st.seq, self.d.clock.now().saturating_duration_since(st.pressed_at))
        };
        let released = tokio::time::Instant::now();
        let wav = match self.d.recorder.stop() {
            Ok(c) if held >= MIN_HOLD => prepare(&c),
            Ok(_) => None,
            Err(e) => {
                crate::logging::warn(&format!("recorder stop failed: {e}"));
                None
            }
        };
        let Some(wav) = wav else {
            crate::logging::info("release: no speech heard, dropped");
            self.to_idle(seq);
            return;
        };
        let lang = self.d.backend.lang();
        let wav = Arc::new(wav);
        let capture = {
            let mut st = lock(&self.st);
            st.audio = Some(wav.clone());
            st.lang = lang;
            st.focus_taken = true;
            st.capture.clone()
        };
        self.d.ui.emit(UiEvent::Phase(Phase::Processing));
        self.d.ui.show_overlay(true);
        self.start_utterance(seq, wav, lang, capture, released + CONTEXT_GRACE);
    }

    /// Called every ~50 ms: level meter while listening, auto-stop after MAX_HOLD.
    pub fn tick(self: &Arc<Self>) {
        let (mic, expired) = {
            let st = lock(&self.st);
            let expired = st.mic_test_started.is_some_and(|t| {
                self.d.clock.now().saturating_duration_since(t) >= MIC_TEST_MAX
            });
            (st.mic_test, expired)
        };
        if mic && expired {
            crate::logging::warn("mic test timed out; stopping and releasing the recorder");
            self.stop_mic_test();
            return;
        }
        if self.reply_tick() {
            return;
        }
        if mic {
            self.d.ui.emit(UiEvent::Listening { level: self.d.recorder.level() });
            return;
        }
        let (seq, held) = {
            let st = lock(&self.st);
            if st.phase != Phase::Listening {
                return;
            }
            (st.seq, self.d.clock.now().saturating_duration_since(st.pressed_at))
        };
        if held >= MAX_HOLD {
            self.release();
            return;
        }
        self.emit_if(seq, UiEvent::Listening { level: self.d.recorder.level() });
    }

    /// Onboarding mic test: the recorder belongs to the test, not the hotkey
    /// flow (no overlay, no ASR, no server warm-up). Level events only.
    pub fn start_mic_test(&self) -> Result<(), String> {
        let _op = lock(&self.ops);
        {
            let st = lock(&self.st);
            if st.mic_test {
                return Ok(());
            }
            if st.phase != Phase::Idle {
                return Err("mic_test_busy".into());
            }
        }
        if let Err(e) = self.d.recorder.start_level_only() {
            crate::logging::warn(&format!("mic test start failed: {e}"));
            return Err(overlay::mic_unavailable(self.d.backend.lang()).into());
        }
        let mut st = lock(&self.st);
        st.mic_test = true;
        st.mic_test_started = Some(self.d.clock.now());
        Ok(())
    }

    /// Ends the onboarding mic test and releases the recorder.
    pub fn stop_mic_test(&self) {
        let _op = lock(&self.ops);
        let active = {
            let mut st = lock(&self.st);
            let a = st.mic_test;
            st.mic_test = false;
            st.mic_test_started = None;
            a
        };
        if active {
            let _ = self.d.recorder.stop();
            self.d.ui.emit(UiEvent::Listening { level: 0.0 });
        }
    }

    /// Enables the global hotkey after onboarding; the mic test is stopped
    /// first so only one owner can hold the recorder.
    pub fn set_hotkey_enabled(&self, on: bool) {
        if on {
            self.stop_mic_test();
        }
        lock(&self.st).hotkey_enabled = on;
    }

    /// Copy the chosen version, restore focus, report, hide after 600 ms.
    pub fn choose(self: &Arc<Self>, v: Version) -> Result<(), String> {
        let _op = lock(&self.ops);
        let (seq, text, focus, lang, v) = {
            let st = lock(&self.st);
            if st.phase != Phase::Processing {
                return Err("nothing to copy".into());
            }
            // While an edit is being applied, copying would use the stale text.
            if st.edit_busy {
                return Err("edit: in progress".into());
            }
            // Enter: the structured version, unless the fidelity check marked it suspect.
            let v = match &st.results.done {
                Some(o) => v.resolve(o.suspect),
                None => v,
            };
            // Never copy text that is still streaming: the structured version only after
            // Done, the clean version once its field is closed.
            let text = match (&st.results.done, v) {
                // The context heading follows the template column's language (the 中/EN toggle).
                (Some(o), _) => copy_text(o, v, st.tpl.lang.unwrap_or(st.lang)),
                (None, Version::Clean) => match &st.results.clean_done {
                    Some(c) => c.clone(),
                    None => return Err("clean version not finished yet".into()),
                },
                (None, Version::Structured | Version::Preferred) => return Err("structured version not finished yet".into()),
            };
            (st.seq, text, st.focus, st.lang, v)
        };
        // Insert-first: the version chosen now replaces what vPrompt typed, or is
        // only copied when the field no longer holds it unchanged.
        let inserted = lock(&self.st).inserted.clone();
        if let Inserted::Done { target, text: old, span } = inserted {
            return self.replace_in_field(seq, v, target, old, span, text, lang);
        }
        if let Err(e) = self.d.clipboard.set_text(&text) {
            crate::logging::warn(&format!("clipboard: {e}"));
            let msg = overlay::copy_failed(lang);
            self.d.ui.emit(UiEvent::Error { message: msg.into() });
            return Err(msg.into());
        }
        if let Some(t) = lock(&self.st).task.take() {
            t.abort();
        }
        self.d.focus.restore(focus);
        // Never type into our own windows (Settings in front at the press).
        let pasted = if self.d.ui.owns_window(focus) { PasteOutcome::NotForeground } else { self.d.focus.paste_into(focus) };
        crate::logging::info(&format!("paste: {pasted:?}"));
        self.d.ui.emit(UiEvent::Copied { version: v, pasted });
        let me = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(HIDE_AFTER_COPY).await;
            me.to_idle(seq);
        });
        Ok(())
    }

    /// Replaces the text vPrompt typed with `new`, after checking the field still
    /// holds it unchanged. Anything else only copies: the field is never edited
    /// on a guess.
    fn replace_in_field(
        self: &Arc<Self>,
        seq: u64,
        v: Version,
        target: WindowHandle,
        old: String,
        span: (usize, usize),
        new: String,
        lang: Lang,
    ) -> Result<(), String> {
        // The overlay has focus: give it back so the field can be read and typed into.
        self.d.focus.restore(target);
        let Some((s, e)) = self.d.field.read(target).and_then(|f| crate::insert::locate(&f.text, &old, span.0)) else {
            return self.copy_only(new, lang);
        };
        if !self.d.field.select(target, s, e) {
            return self.copy_only(new, lang);
        }
        if let Err(err) = self.d.clipboard.set_text(&new) {
            crate::logging::warn(&format!("clipboard: {err}"));
            let msg = overlay::copy_failed(lang);
            self.d.ui.emit(UiEvent::Error { message: msg.to_string() });
            return Err(msg.into());
        }
        let outcome = self.d.focus.paste_into(target);
        if outcome != PasteOutcome::Pasted {
            crate::logging::info(&format!("replace: {outcome:?}"));
            return self.copy_only(new, lang);
        }
        let landed = self
            .d
            .field
            .read(target)
            .map(|f| {
                crate::insert::locate(&f.text, &new, s).is_some()
                    && (old == new || crate::insert::locate(&f.text, &old, s).is_none())
            })
            .unwrap_or(false);
        if !landed {
            crate::logging::info("replace: the new text did not land");
            return self.copy_only(new, lang);
        }
        let end = s + crate::insert::utf16_len(&new);
        {
            let mut st = lock(&self.st);
            if st.seq == seq {
                st.inserted = Inserted::Done { target, text: new, span: (s, end) };
            }
        }
        if let Some(t) = lock(&self.st).task.take() {
            t.abort();
        }
        crate::logging::info(&format!("replace: {outcome:?}"));
        self.d.ui.emit(UiEvent::Copied { version: v, pasted: outcome });
        self.hide_after_copy(seq);
        Ok(())
    }

    /// Puts `text` on the clipboard and says the field was left alone.
    fn copy_only(self: &Arc<Self>, text: String, lang: Lang) -> Result<(), String> {
        if let Err(e) = self.d.clipboard.set_text(&text) {
            crate::logging::warn(&format!("clipboard: {e}"));
            let msg = overlay::copy_failed(lang);
            self.d.ui.emit(UiEvent::Error { message: msg.to_string() });
            return Err(msg.into());
        }
        self.d.ui.emit(UiEvent::Status { key: "copy_only".into(), message: overlay::copy_only(lang) });
        Ok(())
    }

    fn hide_after_copy(self: &Arc<Self>, seq: u64) {
        let me = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(HIDE_AFTER_COPY).await;
            me.to_idle(seq);
        });
    }

    /// Removes an insertion from the field of `target`; says so when it cannot.
    fn take_back(&self, target: WindowHandle, span: (usize, usize), lang: Lang) {
        self.d.focus.restore(target);
        if !self.d.field.delete_range(target, span.0, span.1) {
            self.d.ui.emit(UiEvent::Status { key: "kept".into(), message: overlay::kept_in_place(lang) });
        }
    }

    /// Esc / give up: stop everything, hide, give focus back.
    pub fn cancel(self: &Arc<Self>) {
        let _op = lock(&self.ops);
        if self.reply_discard_locked() {
            return;
        }
        let (seq, phase, focus, taken, inserted, lang) = {
            let st = lock(&self.st);
            (st.seq, st.phase, st.focus, st.focus_taken, st.inserted.clone(), st.lang)
        };
        match phase {
            Phase::Idle => return,
            Phase::Listening => {
                let _ = self.d.recorder.stop();
            }
            Phase::Picking | Phase::Processing => {}
        }
        // Esc after an insertion takes it back out, when the field still holds it.
        if let Inserted::Done { target, span, .. } = inserted {
            self.take_back(target, span, lang);
            lock(&self.st).inserted = Inserted::None;
        }
        self.to_idle(seq);
        if taken {
            self.d.focus.restore(focus);
        }
    }

    /// Manual session pick (wins for 10 minutes). If an utterance is on screen,
    /// re-run it on the same audio with that session's context.
    pub fn pick_session(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let _op = lock(&self.ops);
        let now = self.d.clock.wall();
        if !self.d.context.sessions(now).iter().any(|s| s.session_id == id) {
            return Err(format!("unknown session {id}"));
        }
        let manual = Some((id.to_string(), now));
        let mut st = lock(&self.st);
        st.manual = manual.clone();
        let phase = st.phase;
        // The overlay may be in front now: read the terminal of the window the user came from.
        let target = Some(st.focus);
        match phase {
            Phase::Idle | Phase::Picking => Ok(()),
            Phase::Listening => {
                let seq = st.seq;
                drop(st);
                let rx = self.spawn_capture(seq, manual, target);
                lock(&self.st).capture = Some(rx);
                Ok(())
            }
            Phase::Processing => {
                let Some(wav) = st.audio.clone() else { return Ok(()) };
                if let Some(t) = st.task.take() {
                    t.abort();
                }
                st.seq += 1;
                st.results = Results::default();
                // The agent column follows a 中/EN toggle (non-agent templates carry
                // their language in the template job).
                let lang = match st.tpl.lang {
                    Some(l) if st.tpl.id == tpl::AGENT && st.tpl.lang_overridden => l,
                    _ => st.lang,
                };
                let seq = st.seq;
                // Tells the UI to clear the shown result.
                self.d.ui.emit(UiEvent::Phase(Phase::Processing));
                drop(st);
                let rx = self.spawn_capture(seq, manual, target);
                lock(&self.st).capture = Some(rx.clone());
                let deadline = tokio::time::Instant::now() + PICK_CONTEXT_WAIT;
                self.start_utterance(seq, wav, lang, Some(rx), deadline);
                Ok(())
            }
        }
    }

    fn spawn_capture(
        self: &Arc<Self>,
        seq: u64,
        manual: Option<(String, SystemTime)>,
        target: Option<WindowHandle>,
    ) -> CaptureRx {
        let (tx, rx) = watch::channel(Capture::default());
        let tx = Arc::new(tx);
        let me = self.clone();
        if lock(&self.st).tpl.id != tpl::AGENT {
            // Privacy: no session, terminal or git for non-agent templates.
            self.rt.spawn_blocking(move || {
                let vocab = me.d.context.personal_vocab();
                me.emit_if(seq, UiEvent::Session(session_info(None)));
                tx.send_modify(|c| {
                    c.vocab_only = true;
                    c.vocab = vocab;
                    c.base = Some((String::new(), None));
                    c.pending = 0;
                });
            });
            return rx;
        }
        self.rt.spawn_blocking(move || {
            let terminal = me.d.context.terminal_text(target);
            let now = me.d.clock.wall();
            let sessions = me.d.context.sessions(now);
            let current = pick_current(&sessions, manual, now);
            me.emit_if(seq, UiEvent::Session(session_info(current.as_ref())));
            const PARTS: usize = 3;
            let pending = if current.is_some() { PARTS } else { 0 };
            tx.send_modify(|c| {
                c.base = Some((terminal, current.clone()));
                c.pending = pending;
            });
            let Some(s) = current else { return };
            // Session, git and project vocab are independent: each lands when it is ready.
            for i in 0..PARTS {
                let (me2, s, tx) = (me.clone(), s.clone(), tx.clone());
                me.rt.spawn_blocking(move || {
                    let ctx = &me2.d.context;
                    let part = match i {
                        0 => Part::Session(ctx.session(&s)),
                        1 => Part::Git(ctx.git(&s)),
                        _ => Part::Vocab(ctx.project_vocab(&s)),
                    };
                    tx.send_modify(|c| c.apply(part));
                });
            }
        });
        rx
    }

    fn start_utterance(
        self: &Arc<Self>,
        seq: u64,
        wav: Arc<Vec<u8>>,
        lang: Lang,
        capture: Option<CaptureRx>,
        ctx_deadline: tokio::time::Instant,
    ) {
        let me = self.clone();
        let h = self.rt.spawn(async move { me.run_utterance(seq, wav, lang, capture, ctx_deadline).await });
        let mut st = lock(&self.st);
        if st.seq == seq {
            st.task = Some(h);
        } else {
            h.abort();
        }
    }

    async fn run_utterance(
        self: Arc<Self>,
        seq: u64,
        wav: Arc<Vec<u8>>,
        lang: Lang,
        capture: Option<CaptureRx>,
        ctx_deadline: tokio::time::Instant,
    ) {
        let context = match capture {
            Some(mut rx) => {
                // Wait for every part, but at the deadline go with what is there.
                let _ = tokio::time::timeout_at(ctx_deadline, rx.wait_for(Capture::complete)).await;
                rx.borrow().context()
            }
            None => None,
        };
        let clients = match self.d.backend.clients(self.d.ui.clone()).await {
            Ok(c) => c,
            Err(e) => {
                self.emit_if(seq, UiEvent::Pipeline(PipelineEvent::Failed(e)));
                return;
            }
        };
        let (tpl_id, tpl_lang) = {
            let st = lock(&self.st);
            (st.tpl.id.clone(), st.tpl.lang)
        };
        let job = match template_job(&tpl_id, &self.d.backend.custom_templates(), tpl_lang) {
            Ok(j) => j,
            Err(e) => {
                crate::logging::warn(&format!("template: {e}; using plain"));
                template_job(tpl::PLAIN, &[], tpl_lang).expect("plain")
            }
        };
        let u = Utterance {
            wav: wav.as_ref().clone(),
            context: context.clone(),
            lang,
            cloud: clients.cloud,
            local_turn_chars: clients.local_turn_chars,
            template: job,
        };
        {
            let mut st = lock(&self.st);
            st.context = context;
            st.cloud = clients.cloud;
            st.local_turn_chars = clients.local_turn_chars;
            st.tier = clients.tier;
            st.transcript.clear();
        }
        let (tx, mut rx) = mpsc::channel(64);
        let run = pipeline::run(u, clients.asr.as_ref(), clients.llm.as_ref(), tx);
        let me = &self;
        let forward = async move {
            while let Some(ev) = rx.recv().await {
                let done = matches!(ev, PipelineEvent::Done(_));
                if !me.record(seq, ev) {
                    break; // superseded: dropping rx stops the pipeline
                }
                if done {
                    // Typing into the user's field blocks on UI Automation and on
                    // the target coming to the front: never on an async worker.
                    let me2 = me.clone();
                    let _ = tokio::task::spawn_blocking(move || me2.insert_primary(seq)).await;
                }
            }
        };
        tokio::join!(run, forward);
    }

    /// Store and forward a pipeline event; false when `seq` is stale.
    /// Logging happens after the state lock is released.
    fn record(&self, seq: u64, ev: PipelineEvent) -> bool {
        let mut log_line: Option<(&'static str, String)> = None;
        let mut false_start = false;
        let mut tpl_ev: Option<UiEvent> = None;
        {
            let mut st = lock(&self.st);
            if st.seq != seq {
                return false;
            }
            match &ev {
                PipelineEvent::CleanDone(t) => {
                    st.results.clean_done = Some(t.clone());
                    st.clean_at.get_or_insert_with(|| self.d.clock.now());
                }
                PipelineEvent::Done(o) => {
                    st.results.done = Some(o.clone());
                    false_start = o.false_start;
                    let now = self.d.clock.now();
                    let asr_ms = match (st.transcript_at, st.released_at) {
                        (Some(t), Some(r)) => t.saturating_duration_since(r).as_millis(),
                        _ => 0,
                    };
                    let clean_ms = match (st.clean_at, st.transcript_at) {
                        (Some(c), Some(t)) => Some(c.saturating_duration_since(t).as_millis()),
                        _ => None,
                    };
                    let done_ms = st
                        .released_at
                        .map(|r| now.saturating_duration_since(r).as_millis())
                        .unwrap_or(0);
                    let line = utterance_line(
                        if st.cloud { "cloud" } else { "local" },
                        st.tier,
                        asr_ms,
                        clean_ms,
                        done_ms,
                        o,
                        &st.tpl.id,
                        st.tpl.lang.unwrap_or(st.lang),
                        st.tpl.by,
                    );
                    st.last_line = line.clone();
                    log_line = Some(("INFO", line));
                }
                PipelineEvent::Transcript(t) => {
                    st.transcript = t.clone();
                    st.transcript_at = Some(self.d.clock.now());
                    if st.tpl.lang.is_none() {
                        // Same rule as the pipeline: the spoken language, else Settings.
                        let l = tpl::page_lang(None, t, st.lang);
                        st.tpl.lang = Some(l);
                        tpl_ev = Some(UiEvent::Template { id: st.tpl.id.clone(), lang: Some(l) });
                    }
                }
                PipelineEvent::Failed(m) => {
                    log_line = Some((
                        "WARN",
                        format!(
                            "utterance failed: mode={} tier={} error={m}",
                            if st.cloud { "cloud" } else { "local" },
                            st.tier
                        ),
                    ));
                }
                PipelineEvent::CleanPartial(_) | PipelineEvent::StructuredPartial(_) => {}
            }
        }
        if let Some((level, msg)) = log_line {
            crate::logging::log(level, &msg);
        }
        if false_start {
            crate::logging::debug("clean: collapsed a false start");
        }
        if let Some(e) = tpl_ev {
            self.d.ui.emit(e);
        }
        self.d.ui.emit(UiEvent::Pipeline(ev));
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime};

    use async_trait::async_trait;
    use futures::stream::{BoxStream, StreamExt};
    use serde_json::Value;
    use vprompt_core::client::chat_stream::ChatStream;
    use vprompt_core::client::openai_asr::Asr;
    use vprompt_core::context::current::SessionRef;
    use vprompt_core::pipeline::PipelineEvent;
    use vprompt_core::prompt::lang::Lang;
    use vprompt_core::prompt::struct_prompt::ChatMessage;

    use crate::overlay::{PasteOutcome, Phase, UiEvent, Version, copy_text};
    use crate::platform::{Captured, Clipboard, Focus, PlatformError, WindowHandle, WindowInfo};
    use crate::settings::CustomTemplate;

    /// 48 kHz stereo capture: 0.5 s faint noise, 1 s of a 220 Hz tone at `amp`, 0.5 s noise.
    fn stereo_clip(amp: f32) -> Captured {
        let rate = 48_000usize;
        let mut x = 1u32;
        let mut mono = Vec::with_capacity(rate * 2);
        for i in 0..rate * 2 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = 0.0003 * ((x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0);
            let tone = if (rate / 2..rate * 3 / 2).contains(&i) {
                amp * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / rate as f32).sin()
            } else {
                0.0
            };
            mono.push(n + tone);
        }
        Captured { samples: mono.iter().flat_map(|&s| [s, s]).collect(), rate: 48_000, channels: 2 }
    }

    fn wav_peak(wav: &[u8]) -> i16 {
        let r = hound::WavReader::new(std::io::Cursor::new(wav.to_vec())).unwrap();
        r.into_samples::<i16>().map(|s| s.unwrap().saturating_abs()).max().unwrap_or(0)
    }

    #[test]
    fn prepare_keeps_and_boosts_quiet_speech() {
        // The VMware probe: speech peaking near 0.03, frames under the 0.01 floor.
        let wav = prepare(&stereo_clip(0.008)).expect("quiet speech kept");
        assert!(wav_peak(&wav) > i16::MAX / 10, "boosted to a usable level");
    }

    #[test]
    fn prepare_leaves_normal_speech_unchanged() {
        let c = stereo_clip(0.3);
        let wav = prepare(&c).expect("speech kept");
        let mono = to_mono_16k(&c);
        assert_eq!(wav, encode_wav(trim_silence(&mono, TARGET_RATE), TARGET_RATE));
    }

    #[test]
    fn prepare_still_drops_silence_and_noise() {
        assert!(prepare(&stereo_clip(0.0)).is_none());
        assert!(prepare(&Captured { samples: vec![0.0; 96_000], rate: 48_000, channels: 2 }).is_none());
    }

    // ---- fakes ----

    pub struct FakeClock {
        base: Instant,
        wall: SystemTime,
        off: Mutex<Duration>,
    }
    impl FakeClock {
        pub fn new() -> Arc<Self> {
            Arc::new(Self { base: Instant::now(), wall: SystemTime::now(), off: Mutex::new(Duration::ZERO) })
        }
        pub fn advance(&self, d: Duration) {
            *self.off.lock().unwrap() += d;
        }
    }
    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            self.base + *self.off.lock().unwrap()
        }
        fn wall(&self) -> SystemTime {
            self.wall + *self.off.lock().unwrap()
        }
    }

    #[derive(Default)]
    pub struct FakeRec {
        pub started: AtomicUsize,
        pub stopped: AtomicUsize,
        pub level_only_starts: AtomicUsize,
        pub samples: Mutex<Vec<f32>>,
        pub fail_start: AtomicBool,
    }
    impl AudioSource for FakeRec {
        fn start(&self) -> Result<(), String> {
            if self.fail_start.load(Ordering::SeqCst) {
                return Err("no input device".into());
            }
            self.started.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn start_level_only(&self) -> Result<(), String> {
            self.level_only_starts.fetch_add(1, Ordering::SeqCst);
            self.start()
        }
        fn stop(&self) -> Result<Captured, String> {
            self.stopped.fetch_add(1, Ordering::SeqCst);
            Ok(Captured { samples: self.samples.lock().unwrap().clone(), rate: 16_000, channels: 1 })
        }
        fn level(&self) -> f32 {
            0.25
        }
    }

    pub fn speech(secs: f32) -> Vec<f32> {
        (0..(16_000.0 * secs) as usize)
            .map(|i| 0.4 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin())
            .collect()
    }

    pub fn session(id: &str, label: &str) -> SessionRef {
        SessionRef {
            agent: "claude".into(),
            session_id: id.into(),
            transcript_path: String::new(),
            cwd: r"E:\nowhere".into(),
            last_user_ts: SystemTime::now(),
            label: label.into(),
        }
    }

    pub struct FakeCtx {
        pub sessions: Vec<SessionRef>,
        /// Delay of the session transcript read.
        pub read_delay: Duration,
        /// Delay of the project vocab.
        pub vocab_delay: Duration,
        pub terminal: String,
        pub reads: Mutex<Vec<Option<String>>>,
        pub terminal_targets: Mutex<Vec<Option<WindowHandle>>>,
        /// Personal / project vocabulary for non-agent templates.
        pub personal: Vec<String>,
        pub session_lists: AtomicUsize,
    }
    impl FakeCtx {
        pub fn new(sessions: Vec<SessionRef>) -> Arc<Self> {
            Arc::new(Self::plain(sessions))
        }
        pub fn plain(sessions: Vec<SessionRef>) -> Self {
            Self {
                sessions,
                read_delay: Duration::ZERO,
                vocab_delay: Duration::ZERO,
                terminal: String::new(),
                reads: Mutex::new(vec![]),
                terminal_targets: Mutex::new(vec![]),
                personal: vec!["PersonalWord".into()],
                session_lists: AtomicUsize::new(0),
            }
        }
    }
    /// Hotword that only the fake session transcript yields.
    pub const SESSION_NAME: &str = "session_only_name";
    impl ContextSource for FakeCtx {
        fn terminal_text(&self, target: Option<WindowHandle>) -> String {
            self.terminal_targets.lock().unwrap().push(target);
            self.terminal.clone()
        }
        fn sessions(&self, _now: SystemTime) -> Vec<SessionRef> {
            self.session_lists.fetch_add(1, Ordering::SeqCst);
            self.sessions.clone()
        }
        fn personal_vocab(&self) -> Vec<String> {
            self.personal.clone()
        }
        fn session(&self, s: &SessionRef) -> Option<SessionContext> {
            std::thread::sleep(self.read_delay);
            self.reads.lock().unwrap().push(Some(s.session_id.clone()));
            Some(SessionContext { names: vec![SESSION_NAME.into()], ..Default::default() })
        }
        fn git(&self, _s: &SessionRef) -> Option<GitContext> {
            None
        }
        fn project_vocab(&self, _s: &SessionRef) -> Vec<String> {
            std::thread::sleep(self.vocab_delay);
            vec!["HotwordMatcher".into()]
        }
    }

    #[derive(Default)]
    pub struct FakeUi {
        pub events: Mutex<Vec<UiEvent>>,
        pub shows: Mutex<Vec<bool>>,
        pub hides: AtomicUsize,
    }
    impl FakeUi {
        pub fn names(&self) -> Vec<String> {
            self.events.lock().unwrap().iter().map(describe).collect()
        }
        pub fn has_done(&self) -> bool {
            self.events.lock().unwrap().iter().any(|e| matches!(e, UiEvent::Pipeline(PipelineEvent::Done(_))))
        }
        pub fn status_keys(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    UiEvent::Status { key, .. } => Some(key.clone()),
                    _ => None,
                })
                .collect()
        }
        pub fn done_count(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| matches!(e, UiEvent::Pipeline(PipelineEvent::Done(_))))
                .count()
        }
    }
    /// Short description of an event, e.g. "phase:listening", "pipeline:Done".
    pub fn describe(e: &UiEvent) -> String {
        match e {
            UiEvent::Phase(p) => format!("phase:{}", p.as_str()),
            UiEvent::Pipeline(p) => format!("pipeline:{}", crate::overlay::pipeline_kind(p)),
            other => other.name().to_string(),
        }
    }
    impl Ui for FakeUi {
        fn emit(&self, ev: UiEvent) {
            self.events.lock().unwrap().push(ev);
        }
        fn show_overlay(&self, focus: bool) {
            self.shows.lock().unwrap().push(focus);
        }
        fn hide_overlay(&self) {
            self.hides.fetch_add(1, Ordering::SeqCst);
        }
        fn owns_window(&self, h: WindowHandle) -> bool {
            h == OVERLAY_HWND
        }
    }

    /// Fake ASR: records calls; optionally hangs until dropped.
    pub struct FakeAsr {
        pub text: String,
        pub hang: bool,
        pub calls: AtomicUsize,
        pub dropped: AtomicUsize,
        pub hotwords: Mutex<Vec<Vec<String>>>,
        pub wavs: Mutex<Vec<usize>>,
    }
    impl FakeAsr {
        pub fn new(text: &str, hang: bool) -> Arc<Self> {
            Arc::new(Self {
                text: text.into(),
                hang,
                calls: AtomicUsize::new(0),
                dropped: AtomicUsize::new(0),
                hotwords: Mutex::new(vec![]),
                wavs: Mutex::new(vec![]),
            })
        }
    }
    struct OnDrop<'a>(&'a AtomicUsize);
    impl Drop for OnDrop<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[async_trait]
    impl Asr for FakeAsr {
        async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> vprompt_core::client::Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.hotwords.lock().unwrap().push(hotwords.to_vec());
            self.wavs.lock().unwrap().push(wav.len());
            let _guard = OnDrop(&self.dropped);
            if self.hang {
                futures::future::pending::<()>().await;
            }
            Ok(self.text.clone())
        }
    }

    pub struct FakeChat;
    #[async_trait]
    impl ChatStream for FakeChat {
        async fn stream(
            &self,
            _m: &[ChatMessage],
            _s: &Value,
            _n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            let json = r###"{"clean":"把 foo 函数改成 bar 然后跑一下单元测试看看结果","structured":"## 任务\n把 `foo` 函数改成 `bar`，然后跑一下单元测试看看结果。","template":"task","refs":[]}"###;
            let parts: Vec<vprompt_core::client::Result<String>> =
                json.as_bytes().chunks(16).map(|c| Ok(String::from_utf8_lossy(c).into_owned())).collect();
            Ok(futures::stream::iter(parts).boxed())
        }
    }

    /// Streams one complete JSON reply and ends.
    pub struct FixedChat(pub String);
    #[async_trait]
    impl ChatStream for FixedChat {
        async fn stream(
            &self,
            _m: &[ChatMessage],
            _s: &Value,
            _n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            let chars: Vec<char> = self.0.chars().collect();
            let parts: Vec<vprompt_core::client::Result<String>> =
                chars.chunks(12).map(|c| Ok(c.iter().collect::<String>())).collect();
            Ok(futures::stream::iter(parts).boxed())
        }
    }

    /// Counts structuring calls (an edit may re-run the pass).
    pub struct CountingChat {
        pub inner: Arc<dyn ChatStream>,
        pub calls: AtomicUsize,
    }
    impl CountingChat {
        pub fn new(inner: Arc<dyn ChatStream>) -> Arc<Self> {
            Arc::new(Self { inner, calls: AtomicUsize::new(0) })
        }
    }
    #[async_trait]
    impl ChatStream for CountingChat {
        async fn stream(
            &self,
            m: &[ChatMessage],
            s: &Value,
            n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.stream(m, s, n).await
        }
    }

    /// Delays the stream so a concurrent edit/copy can be observed.
    pub struct SlowChat {
        pub inner: Arc<dyn ChatStream>,
        pub delay: Duration,
    }
    #[async_trait]
    impl ChatStream for SlowChat {
        async fn stream(
            &self,
            m: &[ChatMessage],
            s: &Value,
            n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            tokio::time::sleep(self.delay).await;
            self.inner.stream(m, s, n).await
        }
    }

    pub struct FakeBackend {
        pub asr: Arc<FakeAsr>,
        pub llm: Mutex<Arc<dyn ChatStream>>,
        pub calls: AtomicUsize,
        pub lang: Lang,
        pub templates: Mutex<Vec<CustomTemplate>>,
        /// Clients report cloud mode (redaction on).
        pub cloud: AtomicBool,
    }
    #[async_trait]
    impl Backend for FakeBackend {
        fn lang(&self) -> Lang {
            self.lang
        }
        fn custom_templates(&self) -> Vec<CustomTemplate> {
            self.templates.lock().unwrap().clone()
        }
        async fn clients(&self, _ui: Arc<dyn Ui>) -> Result<Clients, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Clients {
                asr: self.asr.clone(),
                llm: self.llm.lock().unwrap().clone(),
                cloud: self.cloud.load(Ordering::SeqCst),
                local_turn_chars: vprompt_core::context::vocab::TURN_CHARS,
                tier: "test",
            })
        }
    }

    /// A text field the paste writes into, in UTF-16 offsets like the real one.
    #[derive(Default)]
    pub struct FakeField {
        pub text: Mutex<String>,
        pub selection: Mutex<(usize, usize)>,
        pub selected: Mutex<Vec<(usize, usize)>>,
        pub deleted: Mutex<Vec<(usize, usize)>>,
        /// When true, `read` returns None (a password box, an unreadable app).
        pub unreadable: Mutex<bool>,
    }

    impl FakeField {
        pub fn new(text: &str, caret: usize) -> Self {
            let f = FakeField::default();
            *f.text.lock().unwrap() = text.to_string();
            *f.selection.lock().unwrap() = (caret, caret);
            f
        }

        /// Replaces the selection with `t` (what a paste does) and moves the caret.
        pub fn paste(&self, t: &str) {
            let (a, b) = *self.selection.lock().unwrap();
            let mut u: Vec<u16> = self.text.lock().unwrap().encode_utf16().collect();
            let ins: Vec<u16> = t.encode_utf16().collect();
            let b = b.min(u.len());
            u.splice(a..b, ins.iter().copied());
            *self.text.lock().unwrap() = String::from_utf16(&u).unwrap();
            *self.selection.lock().unwrap() = (a + ins.len(), a + ins.len());
        }
    }

    impl crate::platform::TextField for FakeField {
        fn read(&self, _h: WindowHandle) -> Option<crate::platform::FieldText> {
            if *self.unreadable.lock().unwrap() {
                return None;
            }
            Some(crate::platform::FieldText { text: self.text.lock().unwrap().clone() })
        }

        fn selection(&self, _h: WindowHandle) -> Option<(usize, usize)> {
            Some(*self.selection.lock().unwrap())
        }

        fn select(&self, _h: WindowHandle, start: usize, end: usize) -> bool {
            self.selected.lock().unwrap().push((start, end));
            *self.selection.lock().unwrap() = (start, end);
            true
        }

        fn delete_range(&self, _h: WindowHandle, start: usize, end: usize) -> bool {
            self.deleted.lock().unwrap().push((start, end));
            let (a, b) = (start, end);
            let mut u: Vec<u16> = self.text.lock().unwrap().encode_utf16().collect();
            let b = b.min(u.len());
            u.drain(a..b);
            *self.text.lock().unwrap() = String::from_utf16(&u).unwrap();
            *self.selection.lock().unwrap() = (a, a);
            true
        }
    }

    #[derive(Default)]
    pub struct FakeClip {
        pub text: Mutex<Option<String>>,
        pub fail: AtomicBool,
    }
    impl Clipboard for FakeClip {
        fn set_text(&self, s: &str) -> crate::platform::Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(PlatformError("clipboard locked".into()));
            }
            *self.text.lock().unwrap() = Some(s.to_string());
            Ok(())
        }
    }

    /// Teams reader returning a fixed snapshot (None: not readable).
    #[derive(Default)]
    pub struct FakeChatReader {
        pub snap: Mutex<Option<vprompt_core::reply::conversation::ChatSnapshot>>,
        pub reads: Mutex<Vec<WindowHandle>>,
        /// How long a read takes.
        pub delay: Mutex<Duration>,
        /// The read panics (a UIA/COM failure).
        pub panic: AtomicBool,
    }
    impl crate::platform::ChatReader for FakeChatReader {
        fn read_chat(&self, h: WindowHandle) -> Option<vprompt_core::reply::conversation::ChatSnapshot> {
            self.reads.lock().unwrap().push(h);
            std::thread::sleep(*self.delay.lock().unwrap());
            if self.panic.load(Ordering::SeqCst) {
                panic!("reader crashed");
            }
            self.snap.lock().unwrap().clone()
        }
    }

    /// Selection source returning a fixed text (None: nothing selected).
    #[derive(Default)]
    pub struct FakeSelection {
        pub text: Mutex<Option<String>>,
        pub calls: AtomicUsize,
        pub targets: Mutex<Vec<WindowHandle>>,
        /// How long the copy takes.
        pub delay: Mutex<Duration>,
    }
    impl SelectionSource for FakeSelection {
        fn copy_selection(&self, target: WindowHandle) -> Option<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.targets.lock().unwrap().push(target);
            std::thread::sleep(*self.delay.lock().unwrap());
            self.text.lock().unwrap().clone()
        }
    }

    /// Handle the fake UI treats as its own overlay window.
    pub const OVERLAY_HWND: WindowHandle = WindowHandle(9999);

    pub struct FakeFocus {
        pub fg: Mutex<WindowHandle>,
        pub restored: Mutex<Vec<WindowHandle>>,
        /// What `paste_into` answers, and the windows it was asked to paste into.
        pub paste: Mutex<PasteOutcome>,
        pub pasted: Mutex<Vec<WindowHandle>>,
        /// restore / paste calls in order.
        pub calls: Mutex<Vec<&'static str>>,
        /// Process and title of every window (the fake has one app at a time).
        pub info: Mutex<WindowInfo>,
        pub info_reads: Mutex<Vec<WindowHandle>>,
        /// Where a paste lands: the clipboard text goes in at the field's selection.
        pub field: Mutex<Option<Arc<FakeField>>>,
        pub clip: Mutex<Option<Arc<FakeClip>>>,
    }
    impl Default for FakeFocus {
        fn default() -> Self {
            Self {
                fg: Mutex::new(WindowHandle(4242)),
                restored: Mutex::new(vec![]),
                paste: Mutex::new(PasteOutcome::Pasted),
                pasted: Mutex::new(vec![]),
                calls: Mutex::new(vec![]),
                info: Mutex::new(WindowInfo { process: "WindowsTerminal.exe".into(), title: "pwsh".into() }),
                info_reads: Mutex::new(vec![]),
                field: Mutex::new(None),
                clip: Mutex::new(None),
            }
        }
    }
    impl Focus for FakeFocus {
        fn foreground(&self) -> WindowHandle {
            *self.fg.lock().unwrap()
        }
        fn restore(&self, h: WindowHandle) {
            self.restored.lock().unwrap().push(h);
            self.calls.lock().unwrap().push("restore");
        }
        fn paste_into(&self, h: WindowHandle) -> PasteOutcome {
            self.pasted.lock().unwrap().push(h);
            self.calls.lock().unwrap().push("paste");
            let outcome = *self.paste.lock().unwrap();
            if outcome == PasteOutcome::Pasted {
                if let (Some(f), Some(c)) = (self.field.lock().unwrap().clone(), self.clip.lock().unwrap().clone()) {
                    let t = c.text.lock().unwrap().clone().unwrap_or_default();
                    f.paste(&t);
                }
            }
            outcome
        }
        fn window_info(&self, h: WindowHandle) -> Option<WindowInfo> {
            self.info_reads.lock().unwrap().push(h);
            Some(self.info.lock().unwrap().clone())
        }
    }

    pub struct Rig {
        pub c: Arc<Controller>,
        pub clock: Arc<FakeClock>,
        pub rec: Arc<FakeRec>,
        pub ctx: Arc<FakeCtx>,
        pub ui: Arc<FakeUi>,
        pub backend: Arc<FakeBackend>,
        pub clip: Arc<FakeClip>,
        pub focus: Arc<FakeFocus>,
        pub chat: Arc<FakeChatReader>,
        pub selection: Arc<FakeSelection>,
        pub field: Arc<FakeField>,
    }

    impl Rig {
        /// Swaps the model used by later calls.
        pub fn set_llm(&self, llm: Arc<dyn ChatStream>) {
            *self.backend.llm.lock().unwrap() = llm;
        }
    }

    /// Streams `chunks`, then never ends (Done only after the 60 s deadline).
    pub struct StallChat(pub Vec<&'static str>);
    #[async_trait]
    impl ChatStream for StallChat {
        async fn stream(
            &self,
            _m: &[ChatMessage],
            _s: &Value,
            _n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            let parts: Vec<vprompt_core::client::Result<String>> = self.0.iter().map(|c| Ok(c.to_string())).collect();
            Ok(futures::stream::iter(parts).chain(futures::stream::pending()).boxed())
        }
    }

    pub fn rig_with(ctx: Arc<FakeCtx>, asr: Arc<FakeAsr>) -> Rig {
        rig_full(ctx, asr, Arc::new(FakeChat))
    }

    pub fn rig_full(ctx: Arc<FakeCtx>, asr: Arc<FakeAsr>, llm: Arc<dyn ChatStream>) -> Rig {
        let clock = FakeClock::new();
        let rec = Arc::new(FakeRec::default());
        *rec.samples.lock().unwrap() = speech(1.0);
        let ui = Arc::new(FakeUi::default());
        let backend = Arc::new(FakeBackend {
            asr,
            llm: Mutex::new(llm),
            calls: AtomicUsize::new(0),
            lang: Lang::Zh,
            templates: Mutex::new(vec![]),
            cloud: AtomicBool::new(false),
        });
        let clip = Arc::new(FakeClip::default());
        let focus = Arc::new(FakeFocus::default());
        let chat = Arc::new(FakeChatReader::default());
        let selection = Arc::new(FakeSelection::default());
        let field = Arc::new(FakeField::new("", 0));
        *focus.field.lock().unwrap() = Some(field.clone());
        *focus.clip.lock().unwrap() = Some(clip.clone());
        let c = Controller::new(
            Deps {
                recorder: rec.clone(),
                context: ctx.clone(),
                backend: backend.clone(),
                ui: ui.clone(),
                clock: clock.clone(),
                clipboard: clip.clone(),
                focus: focus.clone(),
                chat: chat.clone(),
                selection: selection.clone(),
                field: field.clone(),
            },
            tokio::runtime::Handle::current(),
        );
        // Tests model an onboarded user unless they turn it off explicitly.
        c.set_hotkey_enabled(true);
        Rig { c, clock, rec, ctx, ui, backend, clip, focus, chat, selection, field }
    }

    fn rig() -> Rig {
        rig_with(
            FakeCtx::new(vec![session("s1", "vprompt 修热词"), session("s2", "other 另一个")]),
            FakeAsr::new("把 foo 函数改成 bar 然后跑一下单元测试看看结果", false),
        )
    }

    pub async fn wait_until(what: &str, secs: u64, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            if t.elapsed() > Duration::from_secs(secs) {
                panic!("timed out waiting for {what}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// press, hold `held` (fake clock), release; blocking calls run off the async worker.
    /// Hotkey press (opens the picker) and Space down: recording.
    async fn start(r: &Rig) {
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
    }

    /// Hotkey press (opens the picker), Space down, hold, Space up.
    async fn hold(r: &Rig, held: Duration) {
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(held);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
    }

    // ---- tests ----

    #[tokio::test(flavor = "multi_thread")]
    async fn short_press_is_ignored() {
        let r = rig();
        hold(&r, Duration::from_millis(120)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 1);
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 1);
        assert_eq!(r.backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(r.backend.asr.calls.load(Ordering::SeqCst), 0);
        assert!(!r.ui.names().contains(&"phase:processing".to_string()), "{:?}", r.ui.names());
        assert_eq!(r.c.phase(), Phase::Idle);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hotkey_is_inert_until_onboarding_finishes() {
        let r = rig();
        r.c.set_hotkey_enabled(false);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 0, "no recording during onboarding");
        assert!(r.ui.shows.lock().unwrap().is_empty(), "no overlay during onboarding");
        assert!(!r.ui.names().contains(&"phase:listening".to_string()), "{:?}", r.ui.names());

        // Finish: enabled immediately (no restart), normal flow follows.
        r.c.set_hotkey_enabled(true);
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        assert!(!r.ui.shows.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mic_test_owns_the_recorder_and_blocks_the_hotkey() {
        let r = rig();
        r.c.start_mic_test().unwrap();
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        r.c.tick();
        assert!(r.ui.names().contains(&"listening".to_string()), "{:?}", r.ui.names());

        // A hotkey press while the test owns the recorder does nothing.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        assert!(r.ui.shows.lock().unwrap().is_empty());
        r.c.stop_mic_test();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 1);

        // Enabling the hotkey releases any active mic test first.
        r.c.start_mic_test().unwrap();
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 2);
        r.c.set_hotkey_enabled(true);
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 2, "recorder released");
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mic_test_is_level_only_and_times_out() {
        let r = rig();
        r.c.set_hotkey_enabled(false);
        r.c.start_mic_test().unwrap();
        assert_eq!(r.rec.level_only_starts.load(Ordering::SeqCst), 1);
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        // Buffered samples are not grown by the fake; the real recorder skips
        // them in this mode. The hard timeout releases the microphone.
        r.clock.advance(MIC_TEST_MAX + Duration::from_secs(1));
        r.c.tick();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 1, "timed-out test releases the recorder");
        // The mic can be tested again afterwards (state was cleared).
        r.c.start_mic_test().unwrap();
        assert_eq!(r.rec.level_only_starts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn utterance_line_has_fields_and_no_text() {
        use vprompt_core::check::output::Fallback;
        let out = StructOut {
            clean: "SECRET clean words".into(),
            structured: "SECRET structured words".into(),
            template: "task".into(),
            refs: Vec::new(),
            fallback: None,
            additions: Vec::new(),
            drops: Vec::new(),
            suspect: false,
            false_start: false,
        };
        let line = utterance_line("local", "gpu_small", 120, None, 340, &out, "email", Lang::En, DetectedBy::Title);
        assert!(line.starts_with("utterance:"), "{line}");
        for field in [
            "mode=local",
            "tier=gpu_small",
            "asr_ms=120",
            "clean_ms=na",
            "done_ms=340",
            "fallback=none",
            "refs=0",
            "suspect=false",
            "template=email",
            "lang=en",
            "detected_by=title",
        ] {
            assert!(line.contains(field), "{field} missing: {line}");
        }
        assert!(!line.contains("SECRET"), "no transcript/clean text: {line}");
        let line = utterance_line("cloud", "cloud", 1, Some(2), 3, &out, "agent", Lang::Zh, DetectedBy::Process);
        assert!(line.contains("clean_ms=2"), "{line}");
        assert!(line.contains("template=agent lang=zh detected_by=process"), "{line}");
        let mut fb = out;
        fb.fallback = Some(Fallback::Ratio);
        assert!(utterance_line("local", "cpu", 0, None, 0, &fb, "plain", Lang::Zh, DetectedBy::Fallback)
            .contains("fallback=ratio"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pane_copy_matches_shortcuts_and_refs_rules() {
        // No name from the structured body is said, so the result is suspect;
        // the explicit pane copy must still copy that pane.
        let text = "还是那个报错：登录页面提交按钮点了没反应，帮我看看这个文件为什么没反应";
        let reply = serde_json::json!({
            "clean": text,
            "structured": "## 任务\n修复 LoginForm.vue 的提交问题\n\n## 具体要求\n- 提交按钮可用",
            "template": "bug",
            "refs": [{"source": "terminal", "text": "npm ERR! code E404"}],
        })
        .to_string();
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.terminal = "npm ERR! code E404".into();
        let r = rig_full(Arc::new(ctx), FakeAsr::new(text, false), Arc::new(FixedChat(reply)));
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert!(out.suspect, "LoginForm.vue is an unsaid name");
        assert_eq!(out.refs.len(), 1);

        // Clean button: exactly the clean text, never refs.
        r.c.choose(Version::Clean).unwrap();
        let clean_copy = r.clip.text.lock().unwrap().clone().unwrap();
        assert_eq!(clean_copy, out.clean);
        assert!(!clean_copy.contains("上下文") && !clean_copy.contains("Referenced context"));
        assert!(!clean_copy.contains("E404"));

        // Structured button: structured text plus its refs, even when suspect.
        r.c.choose(Version::Structured).unwrap();
        let struct_copy = r.clip.text.lock().unwrap().clone().unwrap();
        assert!(struct_copy.contains(&out.structured), "{struct_copy}");
        assert!(struct_copy.contains("E404"), "{struct_copy}");
        assert!(
            struct_copy.contains("## 上下文") || struct_copy.contains("## Referenced context"),
            "{struct_copy}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn silent_audio_is_ignored() {
        let r = rig();
        *r.rec.samples.lock().unwrap() = vec![0.0; 32_000];
        hold(&r, Duration::from_secs(2)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 1);
        assert_eq!(r.backend.calls.load(Ordering::SeqCst), 0);
        assert_eq!(r.c.phase(), Phase::Idle);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn press_release_runs_pipeline_to_done() {
        let r = rig();
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let names = r.ui.names();
        assert_eq!(&names[..3], ["phase:picking", "template", "phase:listening"], "{names:?}");
        let pos = |n: &str| names.iter().position(|x| x == n).unwrap_or_else(|| panic!("{n} missing: {names:?}"));
        assert!(pos("phase:processing") < pos("pipeline:Transcript"), "{names:?}");
        assert!(pos("pipeline:Transcript") < pos("pipeline:Done"), "{names:?}");
        assert!(names.contains(&"session".to_string()), "{names:?}");
        assert_eq!(names.last().unwrap(), "pipeline:Done");
        // The picker takes focus (it receives Space); the result overlay does too.
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![true, true]);
        // Context from the current (most recent) session reached the ASR as hotwords.
        assert!(r.backend.asr.hotwords.lock().unwrap()[0].contains(&"HotwordMatcher".to_string()));
        let session = r.ui.events.lock().unwrap().iter().find_map(|e| match e {
            UiEvent::Session(s) => Some(s.clone()),
            _ => None,
        });
        assert_eq!(session.unwrap().label, "vprompt 修热词");
        assert_eq!(r.c.phase(), Phase::Processing);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_press_and_stray_release_are_ignored() {
        let r = rig();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || {
            c.press();
            c.press();
            c.record_start().unwrap();
            c.press();
            assert!(c.record_start().is_err(), "Space repeat while recording");
        })
        .await
        .unwrap();
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        assert_eq!(r.c.phase(), Phase::Listening);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mic_failure_reports_error_and_keeps_the_picker() {
        let r = rig();
        r.rec.fail_start.store(true, Ordering::SeqCst);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().is_err());
        assert!(r.ui.names().contains(&"error".to_string()), "{:?}", r.ui.names());
        // The picker stays (with the error); the overlay keeps focus until Esc.
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 0);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Idle);
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_press_refocuses_the_picker() {
        let r = rig();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        // The user clicked back into the editor: the picker is behind it.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![true, true], "shown again with focus");
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn choose_never_pastes_into_our_own_window() {
        let r = rig();
        // First press ever, with Settings in front: the return window is our own.
        *r.focus.fg.lock().unwrap() = OVERLAY_HWND;
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert!(r.focus.pasted.lock().unwrap().is_empty(), "no Ctrl+V into Settings");
        assert_eq!(copied_outcomes(&r), vec![PasteOutcome::NotForeground]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn new_press_cancels_running_utterance() {
        let r = rig_with(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new("x", true));
        hold(&r, Duration::from_secs(1)).await;
        wait_until("asr call", 5, || r.backend.asr.calls.load(Ordering::SeqCst) == 1).await;
        assert_eq!(r.backend.asr.dropped.load(Ordering::SeqCst), 0);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        wait_until("asr future dropped", 5, || r.backend.asr.dropped.load(Ordering::SeqCst) == 1).await;
        assert_eq!(r.c.phase(), Phase::Picking);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn auto_stop_after_three_minutes() {
        let r = rig();
        start(&r).await;
        r.clock.advance(Duration::from_secs(60));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.tick()).await.unwrap();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0);
        assert!(r.ui.names().contains(&"listening".to_string()));
        r.clock.advance(Duration::from_secs(121));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.tick()).await.unwrap();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 1);
        wait_until("Done", 5, || r.ui.has_done()).await;
        // The real release after the auto-stop is a no-op.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn choose_copies_restores_focus_and_hides() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let done = r.c.last_result().expect("done result");
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Structured)).await.unwrap().unwrap();
        assert_eq!(
            r.clip.text.lock().unwrap().clone().unwrap(),
            copy_text(&done, Version::Structured, Lang::Zh)
        );
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242)]);
        assert!(r.ui.names().contains(&"copied".to_string()));
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 0);
        wait_until("hidden", 3, || r.ui.hides.load(Ordering::SeqCst) == 1).await;
        assert_eq!(r.c.phase(), Phase::Idle);
        assert_eq!(r.ui.names().last().unwrap(), "phase:idle");

        // Clean copy.
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done 2", 5, || r.ui.done_count() == 2).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().clone().unwrap(), r.c.last_result().unwrap().clean);
    }

    fn copied_outcomes(r: &Rig) -> Vec<PasteOutcome> {
        r.ui.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Copied { pasted, .. } => Some(*pasted),
                _ => None,
            })
            .collect()
    }

    // ---- pick-then-speak ----

    #[tokio::test(flavor = "multi_thread")]
    async fn press_opens_picker_without_recording() {
        let r = rig();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 0, "no audio until Space");
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![true], "overlay shown with focus (it receives Space)");
        let names = r.ui.names();
        assert!(names.contains(&"phase:picking".to_string()), "{names:?}");
        assert!(names.contains(&"template".to_string()), "{names:?}");
        assert!(!names.contains(&"phase:listening".to_string()), "{names:?}");
        // No context read yet: the template may still change.
        assert!(r.ctx.terminal_targets.lock().unwrap().is_empty());
        assert_eq!(r.ctx.session_lists.load(Ordering::SeqCst), 0);

        // A second hotkey press while picking starts over with a fresh picker.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![true, true]);
        let picks = r.ui.names().iter().filter(|n| *n == "phase:picking").count();
        assert_eq!(picks, 2, "the first attempt is dropped and a new one begins");
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 0);
        // Space up without Space down: nothing happens either.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn record_start_reads_the_original_window_and_runs_the_pipeline() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
        wait_until("Done", 5, || r.ui.has_done()).await;
        // The overlay is in front while recording: the terminal is read by handle.
        assert_eq!(*r.ctx.terminal_targets.lock().unwrap(), vec![Some(WindowHandle(4242))]);
        let names = r.ui.names();
        let pick = names.iter().position(|n| n == "phase:picking").unwrap();
        let listen = names.iter().position(|n| n == "phase:listening").unwrap();
        assert!(pick < listen, "{names:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn record_start_outside_picking_errs() {
        let r = rig();
        let c = r.c.clone();
        let e = tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap_err();
        assert!(e.contains("not picking"), "{e}");
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 0);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().is_err());
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_template_changes_the_first_generation() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("WindowsTerminal.exe", "pwsh", llm.clone());
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(template_events(&r), vec![("agent".to_string(), Some(Lang::Zh))]);
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.set_template("nope")).await.unwrap().is_err());
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.set_template("email")).await.unwrap().unwrap();
        assert_eq!(template_events(&r).last().unwrap(), &("email".to_string(), None));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(Duration::from_secs(1));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert_eq!(out.template, "email");
        assert_eq!(out.structured, "OUTPUT-ZH");
        // Picked a non-agent template: no terminal / session read, like a detected one.
        assert!(r.ctx.terminal_targets.lock().unwrap().is_empty());
        assert_eq!(r.ctx.session_lists.load(Ordering::SeqCst), 0);
        assert!(r.c.last_utterance_line().contains("template=email lang=zh detected_by=user"), "{}", r.c.last_utterance_line());
        // set_template outside picking is refused.
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.set_template("agent")).await.unwrap().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_while_picking_restores_focus_and_hides() {
        let r = rig();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Idle);
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 1);
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242)]);
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0, "nothing was recording");
        assert_eq!(r.ui.names().last().unwrap(), "phase:idle");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn press_while_result_shown_reopens_the_picker() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        assert_eq!(r.rec.started.load(Ordering::SeqCst), 1, "no new audio until Space");
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![true, true, true]);
    }

    // ---- auto-paste ----

    #[tokio::test(flavor = "multi_thread")]
    async fn choose_pastes_into_the_original_window() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Structured)).await.unwrap().unwrap();
        assert_eq!(*r.focus.pasted.lock().unwrap(), vec![WindowHandle(4242)]);
        assert_eq!(*r.focus.calls.lock().unwrap(), vec!["restore", "paste"], "focus first, then Ctrl+V");
        assert_eq!(copied_outcomes(&r), vec![PasteOutcome::Pasted]);
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 0, "hidden only after the paste went out");
        wait_until("hidden", 3, || r.ui.hides.load(Ordering::SeqCst) == 1).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn choose_reports_when_it_could_not_paste() {
        let r = rig();
        *r.focus.paste.lock().unwrap() = PasteOutcome::NotForeground;
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert!(r.clip.text.lock().unwrap().is_some(), "the text is still on the clipboard");
        assert_eq!(copied_outcomes(&r), vec![PasteOutcome::NotForeground]);
        assert!(!r.ui.names().contains(&"error".to_string()), "{:?}", r.ui.names());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copy_failure_emits_error() {
        let r = rig();
        r.clip.fail.store(true, Ordering::SeqCst);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let c = r.c.clone();
        let res = tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap();
        assert!(res.is_err());
        let msg = r.ui.events.lock().unwrap().iter().find_map(|e| match e {
            UiEvent::Error { message } => Some(message.clone()),
            _ => None,
        });
        assert_eq!(msg.as_deref(), Some("复制失败"));
        assert!(!r.ui.names().contains(&"copied".to_string()));
        assert!(r.focus.restored.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_hides_and_restores_focus() {
        let r = rig_with(FakeCtx::new(vec![]), FakeAsr::new("x", true));
        hold(&r, Duration::from_secs(1)).await;
        wait_until("asr call", 5, || r.backend.asr.calls.load(Ordering::SeqCst) == 1).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        wait_until("asr dropped", 5, || r.backend.asr.dropped.load(Ordering::SeqCst) == 1).await;
        assert_eq!(r.ui.hides.load(Ordering::SeqCst), 1);
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242)]);
        assert_eq!(r.c.phase(), Phase::Idle);
        // No session at all: the overlay is told so (id null).
        let s = r.ui.events.lock().unwrap().iter().find_map(|e| match e {
            UiEvent::Session(s) => Some(s.clone()),
            _ => None,
        });
        assert_eq!(s.unwrap().id, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_capture_waits_at_most_300ms_after_release() {
        // A slow session read: the terminal and project vocab still make it.
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.read_delay = Duration::from_secs(3);
        ctx.terminal = "error: parse_header_v2 failed".into();
        let words = hotwords_with_slow_part(ctx).await;
        assert!(words.contains(&"parse_header_v2".to_string()), "{words:?}");
        assert!(words.contains(&"HotwordMatcher".to_string()), "{words:?}");
        assert!(!words.contains(&SESSION_NAME.to_string()), "{words:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_project_vocab_does_not_hold_back_the_rest() {
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.vocab_delay = Duration::from_secs(3);
        let words = hotwords_with_slow_part(ctx).await;
        assert!(words.contains(&SESSION_NAME.to_string()), "{words:?}");
        assert!(!words.contains(&"HotwordMatcher".to_string()), "{words:?}");
    }

    /// Runs one utterance where one context part takes 3 s; returns the ASR hotwords.
    /// The pipeline must start ~300 ms after release, not wait for the slow part.
    async fn hotwords_with_slow_part(ctx: FakeCtx) -> Vec<String> {
        let r = rig_with(Arc::new(ctx), FakeAsr::new("把 foo 函数改成 bar 然后跑一下单元测试看看结果", false));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(Duration::from_secs(1));
        let t = Instant::now();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        wait_until("asr call", 5, || r.backend.asr.calls.load(Ordering::SeqCst) == 1).await;
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(280), "{waited:?}");
        assert!(waited < Duration::from_millis(1500), "{waited:?}");
        wait_until("Done", 5, || r.ui.has_done()).await;
        let words = r.backend.asr.hotwords.lock().unwrap()[0].clone();
        words
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pick_session_reruns_on_same_audio() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let (list, current) = r.c.sessions();
        assert_eq!(list.len(), 2);
        assert_eq!(current.as_deref(), Some("s1"));
        // After release the overlay is in front; the re-run must still read the original window.
        *r.focus.fg.lock().unwrap() = OVERLAY_HWND;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.pick_session("s2")).await.unwrap().unwrap();
        wait_until("Done 2", 5, || r.ui.done_count() == 2).await;
        assert_eq!(*r.ctx.terminal_targets.lock().unwrap(), vec![Some(WindowHandle(4242)), Some(WindowHandle(4242))]);
        let wavs = r.backend.asr.wavs.lock().unwrap().clone();
        assert_eq!(wavs.len(), 2);
        assert_eq!(wavs[0], wavs[1]);
        assert!(r.ctx.reads.lock().unwrap().contains(&Some("s2".to_string())));
        let labels: Vec<String> = r
            .ui
            .events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Session(s) => Some(s.label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(labels.last().unwrap(), "other 另一个");
        // Manual pick is now the current one for the next press.
        assert_eq!(r.c.sessions().1.as_deref(), Some("s2"));
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.pick_session("nope")).await.unwrap().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn press_while_overlay_focused_keeps_original_window() {
        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        // The result overlay now has focus; the user presses again.
        *r.focus.fg.lock().unwrap() = OVERLAY_HWND;
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done 2", 5, || r.ui.done_count() == 2).await;
        // Both captures read the terminal of the original window, not the overlay.
        assert_eq!(*r.ctx.terminal_targets.lock().unwrap(), vec![Some(WindowHandle(4242)), Some(WindowHandle(4242))]);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242)]);

        // Cancel while listening from the overlay also returns to the original window.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        assert_eq!(*r.focus.restored.lock().unwrap(), vec![WindowHandle(4242), WindowHandle(4242)]);
    }
    fn has_pipeline(r: &Rig, kind: &str) -> bool {
        r.ui.names().iter().any(|n| n == &format!("pipeline:{kind}"))
    }

    const FULL_CLEAN: &str = "把 foo 函数改成 bar 然后跑一下单元测试看看结果";

    #[tokio::test(flavor = "multi_thread")]
    async fn choose_before_done_never_copies_partial_text() {
        // Clean still streaming (not closed): nothing may be copied.
        let llm = Arc::new(StallChat(vec![r#"{"clean":"把 foo 函数改"#]));
        let r = rig_full(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new(FULL_CLEAN, false), llm);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("CleanPartial", 5, || has_pipeline(&r, "CleanPartial")).await;
        for v in [Version::Structured, Version::Clean] {
            let c = r.c.clone();
            assert!(tokio::task::spawn_blocking(move || c.choose(v)).await.unwrap().is_err(), "{v:?}");
        }
        assert_eq!(*r.clip.text.lock().unwrap(), None);
        assert!(!r.ui.names().contains(&"copied".to_string()));
        assert_eq!(r.c.phase(), Phase::Processing);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clean_copy_allowed_once_clean_is_closed() {
        let llm = Arc::new(StallChat(vec![
            r#"{"clean":"把 foo 函数改成 bar "#,
            r###"然后跑一下单元测试看看结果","structured":"## 任务\n把 `foo` 函"###,
        ]));
        let r = rig_full(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new(FULL_CLEAN, false), llm);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("StructuredPartial", 5, || has_pipeline(&r, "StructuredPartial")).await;
        assert!(!r.ui.has_done());
        // The structured version is still streaming: Enter does nothing.
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.choose(Version::Structured)).await.unwrap().is_err());
        assert_eq!(*r.clip.text.lock().unwrap(), None);
        // The clean version is complete: Shift+Enter copies all of it.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some(FULL_CLEAN));
        let copied = r.ui.events.lock().unwrap().iter().find_map(|e| match e {
            UiEvent::Copied { version, .. } => Some(*version),
            _ => None,
        });
        assert_eq!(copied, Some(Version::Clean));
    }

    fn fixed_reply(structured: &str) -> Arc<FixedChat> {
        Arc::new(FixedChat(
            serde_json::json!({"clean": FULL_CLEAN, "structured": structured, "template": "task", "refs": []}).to_string(),
        ))
    }

    fn copied_version(r: &Rig) -> Option<Version> {
        r.ui.events.lock().unwrap().iter().find_map(|e| match e {
            UiEvent::Copied { version, .. } => Some(*version),
            _ => None,
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enter_on_suspect_result_copies_clean() {
        // `auth.ts` was never said: the structured version is kept but marked suspect.
        let llm = fixed_reply("## 任务
把 foo 函数改成 bar，改在 @auth.ts，然后跑一下单元测试看看结果");
        let r = rig_full(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new(FULL_CLEAN, false), llm);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let done = r.c.last_result().unwrap();
        assert!(done.suspect, "{done:?}");
        assert_eq!(done.fallback, None);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Preferred)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some(FULL_CLEAN));
        assert_eq!(copied_version(&r), Some(Version::Clean));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn click_on_suspect_structured_copies_structured() {
        let llm = fixed_reply("## 任务
把 foo 函数改成 bar，改在 @auth.ts，然后跑一下单元测试看看结果");
        let r = rig_full(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new(FULL_CLEAN, false), llm);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let done = r.c.last_result().unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Structured)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().clone().unwrap(), copy_text(&done, Version::Structured, Lang::Zh));
        assert!(r.clip.text.lock().unwrap().clone().unwrap().contains("auth.ts"));
        assert_eq!(copied_version(&r), Some(Version::Structured));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn enter_on_faithful_result_copies_structured_and_waits_for_done() {
        let llm = Arc::new(StallChat(vec![r###"{"clean":"把 foo 函数改成 bar 然后跑一下单元测试看看结果","structured":"## 任"###]));
        let r = rig_full(FakeCtx::new(vec![session("s1", "a")]), FakeAsr::new(FULL_CLEAN, false), llm);
        hold(&r, Duration::from_secs(1)).await;
        wait_until("StructuredPartial", 5, || has_pipeline(&r, "StructuredPartial")).await;
        let c = r.c.clone();
        assert!(tokio::task::spawn_blocking(move || c.choose(Version::Preferred)).await.unwrap().is_err());
        assert_eq!(*r.clip.text.lock().unwrap(), None);

        let r = rig();
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        assert!(!r.c.last_result().unwrap().suspect);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Preferred)).await.unwrap().unwrap();
        assert_eq!(copied_version(&r), Some(Version::Structured));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn clean_edit_substitution_syncs_structured_and_copy_uses_it() {
        let r = rig();
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let old = r.c.last_result().unwrap();
        assert!(old.clean.contains("foo"), "{:?}", old.clean);
        let edited = old.clean.replace("foo", "baz");
        let (out, unmatched) = r.c.apply_edit(EditPane::Clean, edited.clone()).await.unwrap();
        assert!(!unmatched);
        assert_eq!(out.clean, edited);
        assert!(out.structured.contains("baz"), "{:?}", out.structured);
        assert!(!out.structured.contains("foo"), "{:?}", out.structured);
        // Copy uses the edited text currently shown.
        r.c.choose(Version::Clean).unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some(edited.as_str()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn structural_clean_edit_reruns_the_structuring_pass() {
        let llm = CountingChat::new(Arc::new(FakeChat));
        let r = rig_full(
            FakeCtx::new(vec![session("s1", "a")]),
            FakeAsr::new("把 foo 函数改成 bar 然后跑一下单元测试看看结果", false),
            llm.clone(),
        );
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let before = llm.calls.load(Ordering::SeqCst);
        let old = r.c.last_result().unwrap();
        // Words added: not a substitution.
        let edited = format!("{} 顺便看看日志", old.clean);
        let (out, unmatched) = r.c.apply_edit(EditPane::Clean, edited.clone()).await.unwrap();
        assert!(!unmatched);
        assert_eq!(llm.calls.load(Ordering::SeqCst), before + 1, "regenerating must call the model once");
        assert_eq!(out.fallback, None);
        // The model returned its own clean (the old one); the user's edit wins.
        assert_eq!(out.clean, edited, "the edited clean must stay authoritative");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copy_and_concurrent_edits_are_blocked_while_updating() {
        let llm = Arc::new(SlowChat { inner: Arc::new(FakeChat), delay: Duration::from_millis(150) });
        let r = rig_full(
            FakeCtx::new(vec![session("s1", "a")]),
            FakeAsr::new("把 foo 函数改成 bar 然后跑一下单元测试看看结果", false),
            llm,
        );
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let old = r.c.last_result().unwrap();
        let edited = format!("{} 再补充一点", old.clean);
        let c = r.c.clone();
        let edited2 = edited.clone();
        let task = tokio::spawn(async move { c.apply_edit(EditPane::Clean, edited2).await });
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Copy during "更新中…" must not use the stale result.
        let c2 = r.c.clone();
        let err = tokio::task::spawn_blocking(move || c2.choose(Version::Clean))
            .await
            .unwrap()
            .unwrap_err();
        assert!(err.contains("in progress"), "{err}");
        // A second edit is rejected instead of racing.
        let c3 = r.c.clone();
        let err = c3.apply_edit(EditPane::Clean, edited.clone()).await.unwrap_err();
        assert!(err.contains("another edit"), "{err}");

        let (out, _) = task.await.unwrap().unwrap();
        assert_eq!(out.clean, edited);
        r.c.choose(Version::Clean).unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some(edited.as_str()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn structured_edit_syncs_clean_or_reports_unmappable() {
        let r = rig();
        hold(&r, Duration::from_millis(1200)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let old = r.c.last_result().unwrap();

        // Substitution: structured foo -> baz updates the clean pane.
        let (out, unmatched) = r
            .c
            .apply_edit(EditPane::Structured, old.structured.replace("foo", "baz"))
            .await
            .unwrap();
        assert!(!unmatched);
        assert!(out.clean.contains("baz"), "{:?}", out.clean);

        // Structured-only wording cannot be mapped: clean stays, note flag set.
        let before = r.c.last_result().unwrap().clean;
        let (out, unmatched) = r
            .c
            .apply_edit(EditPane::Structured, format!("{}\n- 额外要求：加导出按钮", before))
            .await
            .unwrap();
        assert!(unmatched);
        assert_eq!(out.clean, before);
    }

    // ---- templates ----

    /// Answers by the requested schema: agent `{clean, structured, ...}`,
    /// template `{clean, output}`, plain `{clean}`, switch `{output}`. Records
    /// every request's messages.
    pub struct RoutingChat {
        pub clean: String,
        pub seen: Mutex<Vec<Vec<ChatMessage>>>,
        pub delay: Duration,
    }
    impl RoutingChat {
        pub fn new(clean: &str) -> Arc<Self> {
            Arc::new(Self { clean: clean.into(), seen: Mutex::new(vec![]), delay: Duration::ZERO })
        }
        pub fn slow(clean: &str, delay: Duration) -> Arc<Self> {
            Arc::new(Self { clean: clean.into(), seen: Mutex::new(vec![]), delay })
        }
        fn systems(&self) -> Vec<String> {
            self.seen.lock().unwrap().iter().map(|m| m[0].content.clone()).collect()
        }
        fn last_user(&self) -> String {
            self.seen.lock().unwrap().last().unwrap().last().unwrap().content.clone()
        }
        fn count(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }
    #[async_trait]
    impl ChatStream for RoutingChat {
        async fn stream(
            &self,
            m: &[ChatMessage],
            s: &Value,
            _n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            self.seen.lock().unwrap().push(m.to_vec());
            tokio::time::sleep(self.delay).await;
            let en = m[0].content.contains("English");
            let req: Vec<String> =
                s["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
            let output = if en { "OUTPUT-EN" } else { "OUTPUT-ZH" };
            let json = if req.contains(&"structured".to_string()) {
                serde_json::json!({"clean": self.clean, "structured": format!("## 任务\n{}", self.clean), "template": "task", "refs": []})
            } else if req == ["output"] {
                serde_json::json!({"output": output})
            } else if req == ["clean", "output"] {
                serde_json::json!({"clean": self.clean, "output": output})
            } else {
                serde_json::json!({"clean": self.clean})
            }
            .to_string();
            Ok(futures::stream::iter(vec![Ok(json)]).boxed())
        }
    }

    const MAIL: &str = "帮我跟王老师说一下作业我要晚交两天因为生病了";

    fn template_rig(process: &str, title: &str, llm: Arc<RoutingChat>) -> Rig {
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.terminal = "error: parse_header_v2 failed".into();
        let r = rig_full(Arc::new(ctx), FakeAsr::new(MAIL, false), llm);
        *r.focus.info.lock().unwrap() = WindowInfo { process: process.into(), title: title.into() };
        r
    }

    fn template_events(r: &Rig) -> Vec<(String, Option<Lang>)> {
        r.ui.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Template { id, lang } => Some((id.clone(), *lang)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn browser_mail_gets_email_template_and_no_agent_context() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("chrome.exe", "Inbox - SECRETSUBJ - Gmail - Google Chrome", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert_eq!(out.template, "email");
        assert_eq!(out.structured, "OUTPUT-ZH", "page undecided: spoken Chinese");
        // Privacy: no terminal, session list, transcript or git read; personal vocab only.
        assert!(r.ctx.terminal_targets.lock().unwrap().is_empty(), "terminal read");
        assert_eq!(r.ctx.session_lists.load(Ordering::SeqCst), 0, "sessions listed");
        assert!(r.ctx.reads.lock().unwrap().is_empty(), "session read");
        assert_eq!(r.backend.asr.hotwords.lock().unwrap()[0], vec!["PersonalWord".to_string()]);
        let sent = llm.systems().join("\n") + &llm.last_user();
        assert!(!sent.contains("parse_header_v2") && !sent.contains("<context>"), "{sent}");
        assert!(!sent.contains("SECRETSUBJ") && !sent.contains("Gmail - Google"), "title must not be sent");
        // Overlay told the template; lang known once the transcript is in.
        let evs = template_events(&r);
        assert_eq!(evs.first().unwrap(), &("email".to_string(), None));
        assert_eq!(evs.last().unwrap(), &("email".to_string(), Some(Lang::Zh)));
        // Log line: template fields, no title text.
        let line = r.c.last_utterance_line();
        assert!(line.contains("template=email lang=zh detected_by=title"), "{line}");
        assert!(!line.contains("SECRETSUBJ") && !line.contains("Inbox"), "{line}");
        // Enter copies the template version.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Preferred)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some("OUTPUT-ZH"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn non_agent_hotwords_are_the_personal_vocab_only() {
        let llm = RoutingChat::new(MAIL);
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.personal = vec![];
        let r = rig_full(Arc::new(ctx), FakeAsr::new(MAIL, false), llm.clone());
        *r.focus.info.lock().unwrap() = WindowInfo { process: "ms-teams.exe".into(), title: "Chat".into() };
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        // The session's project vocab (HotwordMatcher) is not used: no hotwords, no vocab line.
        assert!(r.backend.asr.hotwords.lock().unwrap()[0].is_empty());
        let user = llm.last_user();
        assert!(!user.contains("项目词汇") && !user.contains("HotwordMatcher"), "{user}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copy_uses_the_toggled_language_for_the_context_heading() {
        let text = "还是那个报错：登录页面提交按钮点了没反应，帮我看看这个文件为什么没反应";
        let reply = serde_json::json!({
            "clean": text,
            "structured": "## 任务\n修复登录页面提交按钮没反应的问题",
            "template": "bug",
            "refs": [{"source": "terminal", "text": "npm ERR! code E404"}],
        })
        .to_string();
        let mut ctx = FakeCtx::plain(vec![session("s1", "a")]);
        ctx.terminal = "npm ERR! code E404".into();
        let r = rig_full(Arc::new(ctx), FakeAsr::new(text, false), Arc::new(FixedChat(reply)));
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.switch_template("agent".into(), Some(Lang::En)).await.unwrap();
        assert_eq!(out.refs.len(), 1);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Structured)).await.unwrap().unwrap();
        let copied = r.clip.text.lock().unwrap().clone().unwrap();
        assert!(copied.contains("## Referenced context"), "{copied}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_pick_keeps_the_toggled_agent_language() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("WindowsTerminal.exe", "pwsh", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let zh_system = llm.systems()[0].clone();
        // 中/EN toggle to English, then pick a session: the re-run keeps English.
        r.c.switch_template("agent".into(), Some(Lang::En)).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.pick_session("s1")).await.unwrap().unwrap();
        wait_until("Done 2", 5, || r.ui.done_count() == 2).await;
        let rerun_system = llm.systems().last().unwrap().clone();
        assert_ne!(rerun_system, zh_system, "re-run went back to the Settings language");
        assert!(r.c.last_utterance_line().contains("template=agent lang=en"), "{}", r.c.last_utterance_line());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn english_page_title_sets_the_output_language() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("msedge.exe", "Question about homework three | Piazza - Microsoft Edge", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        assert_eq!(r.c.last_result().unwrap().structured, "OUTPUT-EN");
        assert_eq!(template_events(&r)[0], ("piazza".to_string(), Some(Lang::En)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn terminal_keeps_the_agent_template() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("WindowsTerminal.exe", "pwsh", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert!(out.structured.starts_with("## 任务"), "{out:?}");
        assert_eq!(*r.ctx.terminal_targets.lock().unwrap(), vec![Some(WindowHandle(4242))]);
        assert!(llm.last_user().contains("parse_header_v2"), "agent context still sent");
        assert!(r.c.last_utterance_line().contains("template=agent lang=zh detected_by=process"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unknown_app_is_plain_clean_only() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("notepad.exe", "notes.txt - Notepad", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert_eq!(out.template, "none", "single column");
        assert_eq!(out.structured, out.clean);
        assert!(!llm.systems()[0].contains("output"));
        assert!(r.c.last_utterance_line().contains("template=plain"), "{}", r.c.last_utterance_line());
        assert!(r.c.last_utterance_line().contains("detected_by=fallback"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn user_template_matches_first_with_its_language() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("Code.exe", "main.rs", llm.clone());
        *r.backend.templates.lock().unwrap() = vec![CustomTemplate {
            id: "u-1".into(),
            name: "Commit".into(),
            instructions: "USER-INSTRUCTIONS".into(),
            processes: vec!["code".into()],
            title_keywords: vec![],
            lang: "en".into(),
        }];
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let out = r.c.last_result().unwrap();
        assert_eq!(out.template, "u-1");
        assert_eq!(out.structured, "OUTPUT-EN");
        assert!(llm.systems()[0].contains("USER-INSTRUCTIONS"));
        assert!(r.ctx.terminal_targets.lock().unwrap().is_empty());
        assert!(r.c.last_utterance_line().contains("template=u-1 lang=en detected_by=user"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn switching_template_regenerates_from_the_edited_clean() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("notepad.exe", "x", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        // The user edits the clean text first (structural edit: plain needs no call).
        let edited = format!("{}，谢谢老师", r.c.last_result().unwrap().clean);
        let calls = llm.count();
        r.c.apply_edit(EditPane::Clean, edited.clone()).await.unwrap();
        assert_eq!(llm.count(), calls, "plain: no model call for an edit");

        let out = r.c.switch_template("teams".into(), None).await.unwrap();
        assert_eq!(out.clean, edited, "clean is never regenerated");
        assert_eq!(out.structured, "OUTPUT-ZH");
        assert_eq!(out.template, "teams");
        assert_eq!(llm.last_user(), format!("<clean>{edited}</clean>"));
        assert_eq!(template_events(&r).last().unwrap(), &("teams".to_string(), Some(Lang::Zh)));
        // Enter now copies the Teams version.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Preferred)).await.unwrap().unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some("OUTPUT-ZH"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn language_toggle_regenerates_in_the_other_language_and_sticks() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("chrome.exe", "Inbox - Gmail - Google Chrome", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let clean = r.c.last_result().unwrap().clean;
        let out = r.c.switch_template("email".into(), Some(Lang::En)).await.unwrap();
        assert_eq!(out.structured, "OUTPUT-EN");
        assert_eq!(out.clean, clean, "the clean column is never translated");
        // A later template switch keeps the toggled language.
        let out = r.c.switch_template("linkedin".into(), None).await.unwrap();
        assert_eq!(out.structured, "OUTPUT-EN");
        // Switching to plain needs no model call and drops the template column.
        let calls = llm.count();
        let out = r.c.switch_template("plain".into(), None).await.unwrap();
        assert_eq!(llm.count(), calls);
        assert_eq!(out.template, "none");
        // Back to agent: the structured prompt, still without any context.
        let out = r.c.switch_template("agent".into(), None).await.unwrap();
        assert!(out.structured.starts_with("## 任务"), "{out:?}");
        assert!(r.ctx.terminal_targets.lock().unwrap().is_empty());
        assert!(r.c.switch_template("nope".into(), None).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn switch_blocks_copy_and_edits_and_discard_cancels_it() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("notepad.exe", "x", llm.clone());
        // No insert-first here: the clipboard must stay untouched by a switch.
        *r.field.unreadable.lock().unwrap() = true;
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        // Make the switch call slow from now on.
        let slow = RoutingChat::slow(MAIL, Duration::from_secs(3));
        r.set_llm(slow.clone());
        let c = r.c.clone();
        let task = tokio::spawn(async move { c.switch_template("email".into(), None).await });
        wait_until("switch call", 5, || slow.count() == 1).await;
        // Keys and copy are blocked while generating.
        let c = r.c.clone();
        let err = tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap_err();
        assert!(err.contains("in progress"), "{err}");
        assert!(r.c.switch_template("teams".into(), None).await.is_err());
        assert!(r.c.apply_edit(EditPane::Clean, "别的".into()).await.is_err());
        // Discard cancels it promptly.
        let t = Instant::now();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        let res = tokio::time::timeout(Duration::from_secs(2), task).await.expect("switch not cancelled").unwrap();
        assert!(res.is_err());
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(r.c.phase(), Phase::Idle);
        assert_eq!(*r.clip.text.lock().unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn late_switch_result_for_a_replaced_utterance_is_ignored() {
        let llm = RoutingChat::new(MAIL);
        let r = template_rig("notepad.exe", "x", llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done", 5, || r.ui.has_done()).await;
        let slow = RoutingChat::slow(MAIL, Duration::from_millis(400));
        r.set_llm(slow.clone());
        let c = r.c.clone();
        let task = tokio::spawn(async move { c.switch_template("email".into(), None).await });
        wait_until("switch call", 5, || slow.count() == 1).await;
        // A new utterance replaces the shown one.
        r.set_llm(llm.clone());
        hold(&r, Duration::from_secs(1)).await;
        wait_until("Done 2", 5, || r.ui.done_count() == 2).await;
        assert!(task.await.unwrap().is_err());
        tokio::time::sleep(Duration::from_millis(500)).await;
        let out = r.c.last_result().unwrap();
        assert_eq!(out.template, "none", "the new utterance's result stays");
        assert!(!r.ui.events.lock().unwrap().iter().any(|e| matches!(e, UiEvent::Template { id, .. } if id == "email")));
    }

}

#[cfg(test)]
mod insert_tests {
    use std::sync::Arc;

    use super::tests::*;
    use super::*;
    use crate::platform::{WindowHandle, WindowInfo};

    /// A rig whose focused window is `process` and whose field starts with
    /// `text` and the caret at its end; `None` text means an unreadable field.
    fn insert_rig(process: &str, text: Option<&str>) -> Rig {
        let r = rig_full(
            Arc::new(FakeCtx::plain(vec![session("s1", "a")])),
            FakeAsr::new("帮我把登录页的提交按钮改成蓝色", false),
            Arc::new(FakeChat),
        );
        *r.focus.info.lock().unwrap() = WindowInfo { process: process.into(), title: "doc - Word".into() };
        match text {
            Some(t) => {
                *r.field.text.lock().unwrap() = t.to_string();
                let end = crate::insert::utf16_len(t);
                *r.field.selection.lock().unwrap() = (end, end);
            }
            // A password box or an app without a readable text pattern.
            None => *r.field.unreadable.lock().unwrap() = true,
        }
        r
    }

    /// press, speak for a second, release, wait for the result; then give the
    /// insertion (which runs right after the result) a moment to finish.
    async fn speak(r: &Rig) {
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(Duration::from_secs(1));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        wait_until("Done", 5, || r.ui.has_done()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_result_is_typed_into_the_field_and_the_span_recorded() {
        let r = insert_rig("WINWORD.EXE", Some("Hello world"));
        speak(&r).await;
        assert_eq!(*r.focus.pasted.lock().unwrap(), vec![WindowHandle(4242)], "one paste into the user's window");
        let (start, end) = r.c.inserted_span().expect("a span is recorded");
        assert_eq!(start, 11, "the caret started at the end of \"Hello world\"");
        let text = r.field.text.lock().unwrap().clone();
        assert!(text.starts_with("Hello world"), "{text}");
        assert_eq!(crate::insert::utf16_len(&text), end);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_terminal_gets_no_insertion() {
        let r = insert_rig("WindowsTerminal.exe", Some("$ "));
        speak(&r).await;
        assert!(r.focus.pasted.lock().unwrap().is_empty());
        assert!(r.c.inserted_span().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_moved_foreground_window_gets_no_insertion() {
        let r = insert_rig("WINWORD.EXE", Some("Hello"));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        // The user switches to another window while the model works (9999 is our
        // own overlay, which does not count as another window).
        *r.focus.fg.lock().unwrap() = WindowHandle(5555);
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(Duration::from_secs(1));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        wait_until("Done", 5, || r.ui.has_done()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(r.focus.pasted.lock().unwrap().is_empty(), "nothing is typed into the other window");
        assert!(r.c.inserted_span().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_password_field_gets_no_insertion() {
        let r = insert_rig("chrome.exe", None);
        speak(&r).await;
        assert!(r.focus.pasted.lock().unwrap().is_empty());
        assert!(r.c.inserted_span().is_none());
    }  #[tokio::test(flavor = "multi_thread")]
    async fn choosing_the_clean_version_replaces_the_inserted_text() {
        let r = insert_rig("WINWORD.EXE", Some("Hello "));
        speak(&r).await;
        let clean = r.c.last_result().unwrap().clean;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert_eq!(r.field.text.lock().unwrap().clone(), format!("Hello {clean}"));
        assert_eq!(r.field.selected.lock().unwrap().len(), 1, "the inserted span was selected");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_edited_field_is_not_touched() {
        let r = insert_rig("WINWORD.EXE", Some("Hello "));
        speak(&r).await;
        *r.field.text.lock().unwrap() = "完全换了内容".into();
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.choose(Version::Clean)).await.unwrap().unwrap();
        assert!(r.field.selected.lock().unwrap().is_empty(), "nothing is selected");
        assert_eq!(r.field.text.lock().unwrap().clone(), "完全换了内容");
        assert!(r.clip.text.lock().unwrap().is_some());
        assert!(r.ui.status_keys().contains(&"copy_only".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_overlay_in_front_does_not_block_the_insertion() {
        let r = insert_rig("WINWORD.EXE", Some("Hello "));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        // The picker takes focus at the press, as it does on a real desktop.
        *r.focus.fg.lock().unwrap() = OVERLAY_HWND;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.record_start()).await.unwrap().unwrap();
        r.clock.advance(Duration::from_secs(1));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
        wait_until("Done", 5, || r.ui.has_done()).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(r.c.inserted_span().is_some(), "the text goes into the window the user came from");
        assert_eq!(*r.focus.pasted.lock().unwrap(), vec![WindowHandle(4242)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_press_takes_the_inserted_text_back_and_starts_over() {
        let r = insert_rig("WINWORD.EXE", Some("Hello "));
        speak(&r).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.field.text.lock().unwrap().clone(), "Hello ", "the first result is taken back out");
        assert_eq!(r.field.deleted.lock().unwrap().len(), 1);
        assert!(r.c.inserted_span().is_none());
        assert_eq!(r.c.phase(), Phase::Picking, "and a new dictation begins");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn esc_removes_the_inserted_text() {
        let r = insert_rig("WINWORD.EXE", Some("Hello "));
        speak(&r).await;
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.cancel()).await.unwrap();
        assert_eq!(r.field.text.lock().unwrap().clone(), "Hello ");
        assert_eq!(r.field.deleted.lock().unwrap().len(), 1);
    }
}
