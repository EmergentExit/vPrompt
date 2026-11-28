//! Reply assistant flow (a child module of `flow`, so it shares the
//! controller's state, overlay and recorder). See
//! `docs/superpowers/specs/2026-11-11-reply-assistant-design.md`.
//!
//! Reply hotkey -> read the Teams conversation (UIA) or the selection ->
//! one analysis call -> choices -> edit box -> copy. While the edit box is open
//! the dictation hotkey records a spoken instruction that rewrites the reply.
//! Message and reply text live only in memory and in overlay events; the one
//! log line per analysis carries counts only.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use serde_json::{Value, json};
use tokio::task::JoinHandle;
use vprompt_core::prompt::lang::Lang;
use vprompt_core::reply::analysis::{Analysis, PartialAnalysis, Risk, RiskLevel, Source, reply_line};
use vprompt_core::reply::conversation::{Conversation, parse_snapshot, target_block, trusted};
use vprompt_core::reply::prompt::reply_lang;
use vprompt_core::reply::run::{analyze_streaming, repairs_for, rewrite};
use vprompt_core::template as tpl;

use super::{Controller, HIDE_AFTER_COPY, MAX_HOLD, MIN_HOLD, State, lock, prepare};
use crate::overlay::{self, Phase, UiEvent};
use crate::platform::WindowHandle;

/// Clears the flag when dropped (also while unwinding from a panic).
struct ClearOnDrop(Arc<std::sync::atomic::AtomicBool>);
impl Drop for ClearOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// How a dictation-hotkey press is routed while a reply session exists.
pub(super) enum Route {
    /// The edit box is open: record an instruction.
    Instruction,
    /// An instruction is being recorded or applied: ignore.
    Ignore,
    /// Normal dictation (any other reply screen is closed first).
    Dictate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Idle,
    /// Reading the conversation / selection.
    Reading,
    Analyzing,
    Choices,
    /// "Select the message first" (or another notice) is shown.
    Notice,
    Editing,
    /// Recording a spoken instruction.
    Listening,
    /// Transcribing the instruction and rewriting the reply.
    Rewriting,
}

#[derive(Default)]
pub struct ReplyState {
    seq: u64,
    stage: Stage,
    /// Window the reply hotkey was pressed in (Teams); focus returns there.
    focus: WindowHandle,
    conv: Option<Conversation>,
    source: Option<Source>,
    lang: Option<Lang>,
    cloud: bool,
    analysis: Option<Analysis>,
    /// What the analysis call has produced so far (shown while it streams;
    /// its finished replies can already be picked).
    partial: PartialAnalysis,
    /// Text of the edit box (synced by the UI).
    draft: String,
    /// Bumped per rewrite; a late result of an older one is dropped.
    rewrite_seq: u64,
    task: Option<JoinHandle<()>>,
    started: Option<Instant>,
    pressed_at: Option<Instant>,
    /// Last `reply_assist:` log line (tests check it has no text).
    last_line: String,
}

/// Longest wait for the Teams UIA read before falling back to the selection.
#[cfg(not(test))]
const UIA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
#[cfg(test)]
const UIA_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(150);
/// The "select the message first" notice hides itself after this long.
const NOTICE_HIDE: std::time::Duration = std::time::Duration::from_secs(4);

fn quote_json(c: &Conversation) -> Value {
    json!({"author": c.target_author(), "time": c.target_time(), "text": c.target_text()})
}

fn partial_json(p: &PartialAnalysis) -> Value {
    json!({
        "kind": "partial",
        "intent": p.intent.as_deref().unwrap_or(""),
        "risk": p.risk.as_ref().map(|r| json!({"level": r.level.as_str(), "reason": r.reason})),
        "replies": p.replies.iter().map(|r| json!({"stance": r.stance.map(|s| s.as_str()), "text": r.text, "reason": r.reason, "analysis": r.analysis})).collect::<Vec<_>>(),
    })
}

/// The choices picked while the analysis was still streaming, as an analysis.
fn analysis_of(p: &PartialAnalysis) -> Analysis {
    Analysis {
        intent: p.intent.clone().unwrap_or_default(),
        kind: None,
        // Local models write the replies first: the risk may not be known yet.
        risk: p.risk.clone().unwrap_or(Risk { level: RiskLevel::Medium, reason: String::new() }),
        replies: p.replies.clone(),
    }
}

fn analysis_json(a: &Analysis) -> Value {
    json!({
        "kind": "choices",
        "intent": a.intent,
        "risk": {"level": a.risk.level.as_str(), "reason": a.risk.reason},
        "replies": a.replies.iter().map(|r| json!({"stance": r.stance.map(|s| s.as_str()), "text": r.text, "reason": r.reason, "analysis": r.analysis})).collect::<Vec<_>>(),
    })
}

impl Controller {
    fn reply_emit(&self, v: Value) {
        self.d.ui.emit(UiEvent::Reply(v));
    }

    /// Runs `f` on the reply state when `seq` is still the current session.
    fn reply_if<T>(&self, seq: u64, f: impl FnOnce(&mut ReplyState) -> T) -> Option<T> {
        let mut st = lock(&self.st);
        (st.reply.seq == seq).then(|| f(&mut st.reply))
    }

    fn reply_log(&self, seq: u64, source: Source, msgs: usize, a: Option<&Analysis>) {
        self.reply_log_parts(seq, source, msgs, a.map(|a| a.risk.level), a.map(|a| a.replies.len()).unwrap_or(0));
    }

    fn reply_log_parts(&self, seq: u64, source: Source, msgs: usize, risk: Option<RiskLevel>, choices: usize) {
        let line = {
            let st = lock(&self.st);
            let ms = st.reply.started.map(|t| self.d.clock.now().saturating_duration_since(t).as_millis()).unwrap_or(0);
            reply_line(source, msgs, risk, choices, ms)
        };
        crate::logging::info(&line);
        self.reply_if(seq, |r| r.last_line = line);
    }

    /// Reply hotkey pressed.
    pub fn reply_press(self: &Arc<Self>) {
        let _op = lock(&self.ops);
        let (seq, target, own) = {
            let mut st = lock(&self.st);
            if !st.hotkey_enabled {
                crate::logging::info("reply hotkey: ignored (onboarding not finished)");
                return;
            }
            if st.mic_test {
                crate::logging::info("reply hotkey: ignored (microphone test running)");
                return;
            }
            if st.reply.stage == Stage::Reading {
                // A read (UIA / Ctrl+C) is running: a second one would race it.
                crate::logging::info("reply hotkey: ignored (still reading)");
                return;
            }
            // A dictation in progress gives way. Its overlay is in front (or was):
            // the chat to read is the window the dictation came from.
            let mut came_from = None;
            if st.phase != Phase::Idle {
                if let Some(t) = st.task.take() {
                    t.abort();
                }
                if st.phase == Phase::Listening {
                    let _ = self.d.recorder.stop();
                }
                st.seq += 1;
                st.phase = Phase::Idle;
                came_from = Some(st.focus);
                self.d.ui.emit(UiEvent::Phase(Phase::Idle));
            }
            if st.reply.stage == Stage::Listening {
                let _ = self.d.recorder.stop();
            }
            if let Some(t) = st.reply.task.take() {
                t.abort();
            }
            let fg = self.d.focus.foreground();
            let own = self.d.ui.owns_window(fg);
            let r = &mut st.reply;
            r.seq += 1;
            // Pressed again over our own overlay: keep the chat window from before,
            // or the one the interrupted dictation came from.
            if let (true, Some(from)) = (own, came_from) {
                if !self.d.ui.owns_window(from) {
                    r.focus = from;
                }
            } else if !(own && r.focus != WindowHandle::default()) {
                r.focus = fg;
            }
            r.stage = Stage::Reading;
            r.conv = None;
            r.source = None;
            r.analysis = None;
            r.partial = PartialAnalysis::default();
            r.draft.clear();
            r.started = Some(self.d.clock.now());
            crate::logging::info(&format!("reply hotkey: press (foreground {fg:?}, own window: {own})"));
            (r.seq, r.focus, own)
        };
        self.reply_emit(json!({"kind": "reading"}));
        self.d.ui.show_reply_overlay(false);
        let me = self.clone();
        let h = self.rt.spawn(async move { me.reply_run(seq, target, own).await });
        let mut st = lock(&self.st);
        if st.reply.seq == seq {
            st.reply.task = Some(h);
        } else {
            h.abort();
        }
    }

    /// Reads the conversation: Teams via UIA, else (or when that fails) the selection.
    async fn reply_read(self: &Arc<Self>, target: WindowHandle, own: bool) -> (Option<Conversation>, Source) {
        let info = self.d.focus.window_info(target).unwrap_or_default();
        // The window title / process are used here only and dropped.
        let teams = tpl::detect(&info.process, &info.title, &[]).id == tpl::TEAMS;
        // A read abandoned at the timeout may still be running: never start a second one.
        if teams && !self.uia_busy.swap(true, Ordering::SeqCst) {
            let (chat, busy) = (self.d.chat.clone(), self.uia_busy.clone());
            let read = self.rt.spawn_blocking(move || {
                // Released on return and on a panic inside the reader.
                let _release = ClearOnDrop(busy);
                chat.read_chat(target)
            });
            if let Ok(Ok(Some(snap))) = tokio::time::timeout(UIA_TIMEOUT, read).await {
                let (msgs, by) = parse_snapshot(&snap);
                crate::logging::debug(&format!("reply: teams items={} own_by={by:?}", msgs.len()));
                // Only positive own/other evidence is used: otherwise the user's own
                // reply could be presented as the other side's message.
                if trusted(by) {
                    if let Some(c) = target_block(&msgs) {
                        return (Some(c), Source::TeamsUia);
                    }
                }
            }
            crate::logging::info("reply: teams conversation not readable; trying the selection");
        } else if teams {
            crate::logging::info("reply: an earlier teams read is still running; trying the selection");
        }
        let (sel, focus) = (self.d.selection.clone(), self.d.focus.clone());
        let copied = self
            .rt
            .spawn_blocking(move || {
                if own {
                    // Our overlay is in front: Ctrl+C must reach the chat window.
                    focus.restore(target);
                }
                sel.copy_selection(target)
            })
            .await
            .ok()
            .flatten();
        match copied.as_deref().and_then(Conversation::from_selection) {
            Some(c) => (Some(c), Source::Selection),
            None => (None, Source::None),
        }
    }

    async fn reply_run(self: Arc<Self>, seq: u64, target: WindowHandle, own: bool) {
        let ui_lang = self.d.backend.lang();
        let (conv, source) = self.reply_read(target, own).await;
        let Some(conv) = conv else {
            if self.reply_if(seq, |r| r.stage = Stage::Notice).is_none() {
                return;
            }
            self.reply_log(seq, Source::None, 0, None);
            let msg = overlay::reply_no_message(ui_lang, &self.d.backend.reply_hotkey());
            self.reply_emit(json!({"kind": "notice", "message": msg}));
            self.d.ui.show_reply_overlay(true);
            tokio::time::sleep(NOTICE_HIDE).await;
            let _op = lock(&self.ops);
            if self.reply_if(seq, |r| r.stage == Stage::Notice) == Some(true) {
                self.reply_discard_locked();
            }
            return;
        };
        let msgs = conv.len();
        let quote = quote_json(&conv);
        let staged = self.reply_if(seq, |r| {
            r.stage = Stage::Analyzing;
            r.conv = Some(conv.clone());
            r.source = Some(source);
        });
        if staged.is_none() {
            return;
        }
        self.reply_emit(json!({"kind": "analyzing", "quote": quote, "source": source.as_str(), "msgs": msgs}));
        self.d.ui.show_reply_overlay(true);
        let clients = match self.d.backend.clients(self.d.ui.clone()).await {
            Ok(c) => c,
            Err(e) => {
                if self.reply_if(seq, |r| r.stage = Stage::Notice).is_some() {
                    self.reply_log(seq, source, msgs, None);
                    self.reply_emit(json!({"kind": "failed", "message": e}));
                }
                return;
            }
        };
        let lang = reply_lang(&conv, ui_lang);
        let me = self.clone();
        let on_partial = move |p: &PartialAnalysis| me.reply_partial(seq, p);
        let r = analyze_streaming(&conv, lang, clients.cloud, clients.llm.as_ref(), repairs_for(clients.cloud), &on_partial).await;
        let ok = self.reply_if(seq, |st| {
            st.lang = Some(lang);
            st.cloud = clients.cloud;
            match &r {
                Ok(a) => {
                    st.analysis = Some(a.clone());
                    st.stage = Stage::Choices;
                }
                Err(_) => st.stage = Stage::Notice,
            }
        });
        if ok.is_none() {
            return; // replaced or discarded meanwhile
        }
        self.reply_log(seq, source, msgs, r.as_ref().ok());
        match r {
            Ok(a) => self.reply_emit(analysis_json(&a)),
            Err(e) => {
                crate::logging::warn(&format!("reply: analysis failed: {e}"));
                self.reply_emit(json!({"kind": "failed", "message": overlay::reply_failed(ui_lang)}));
            }
        }
    }

    /// The analysis call produced more (fields or a finished reply): show it.
    fn reply_partial(&self, seq: u64, p: &PartialAnalysis) {
        let first = self
            .reply_if(seq, |r| {
                if r.stage != Stage::Analyzing {
                    return None;
                }
                let first = r.partial.replies.is_empty() && !p.replies.is_empty();
                r.partial = p.clone();
                Some((first, r.started))
            })
            .flatten();
        let Some((first, started)) = first else { return };
        if first {
            let ms = started.map(|t| self.d.clock.now().saturating_duration_since(t).as_millis()).unwrap_or(0);
            crate::logging::info(&format!("reply: first choice after {ms} ms"));
        }
        self.reply_emit(partial_json(p));
    }

    /// A choice (0-based) was picked: its text goes into the edit box. While
    /// the analysis still streams, a finished reply can be picked: the rest of
    /// the analysis is then dropped and the shown replies become the choices.
    pub fn reply_pick(&self, index: usize) -> Result<String, String> {
        let _op = lock(&self.ops);
        let early = {
            let mut st = lock(&self.st);
            let r = &mut st.reply;
            match r.stage {
                Stage::Choices => {
                    let text = r
                        .analysis
                        .as_ref()
                        .and_then(|a| a.replies.get(index))
                        .map(|o| o.text.clone())
                        .ok_or_else(|| "reply: no such choice".to_string())?;
                    r.draft = text.clone();
                    r.stage = Stage::Editing;
                    return Ok(text);
                }
                Stage::Analyzing => {
                    let text = r
                        .partial
                        .replies
                        .get(index)
                        .map(|o| o.text.clone())
                        .ok_or_else(|| "reply: no such choice".to_string())?;
                    if let Some(t) = r.task.take() {
                        t.abort();
                    }
                    let a = analysis_of(&r.partial);
                    let (risk, choices) = (r.partial.risk.as_ref().map(|x| x.level), a.replies.len());
                    r.analysis = Some(a);
                    r.draft = text.clone();
                    r.stage = Stage::Editing;
                    let msgs = r.conv.as_ref().map_or(0, |c| c.len());
                    (text, r.seq, r.source.unwrap_or(Source::None), msgs, risk, choices)
                }
                _ => return Err("reply: no choices on screen".into()),
            }
        };
        let (text, seq, source, msgs, risk, choices) = early;
        self.reply_log_parts(seq, source, msgs, risk, choices);
        Ok(text)
    }

    /// Edit box -> choices.
    pub fn reply_back(&self) -> Result<(), String> {
        let _op = lock(&self.ops);
        let mut st = lock(&self.st);
        match st.reply.stage {
            Stage::Editing => {
                st.reply.stage = Stage::Choices;
                Ok(())
            }
            Stage::Listening | Stage::Rewriting => Err("reply: busy".into()),
            _ => Err("reply: not editing".into()),
        }
    }

    /// The edit box text changed.
    pub fn reply_set_draft(&self, text: String) {
        let mut st = lock(&self.st);
        if st.reply.stage == Stage::Editing {
            st.reply.draft = text;
        }
    }

    /// Copy (Ctrl+Enter / button): clipboard, focus back to the chat, hide.
    pub fn reply_copy(self: &Arc<Self>, text: String) -> Result<(), String> {
        let _op = lock(&self.ops);
        let (seq, focus) = {
            let st = lock(&self.st);
            match st.reply.stage {
                Stage::Editing | Stage::Choices => {}
                Stage::Listening | Stage::Rewriting => return Err("reply: busy".into()),
                _ => return Err("reply: nothing to copy".into()),
            }
            (st.reply.seq, st.reply.focus)
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err("reply: empty text".into());
        }
        if let Err(e) = self.d.clipboard.set_text(&text) {
            crate::logging::warn(&format!("clipboard: {e}"));
            let msg = overlay::copy_failed(self.d.backend.lang());
            self.d.ui.emit(UiEvent::Error { message: msg.into() });
            return Err(msg.into());
        }
        {
            let mut st = lock(&self.st);
            if let Some(t) = st.reply.task.take() {
                t.abort();
            }
            st.reply.stage = Stage::Idle;
            st.reply.draft.clear();
            st.reply.conv = None;
            st.reply.analysis = None;
        }
        self.d.focus.restore(focus);
        self.reply_emit(json!({"kind": "copied"}));
        let me = self.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(HIDE_AFTER_COPY).await;
            let _op = lock(&me.ops);
            let st = lock(&me.st);
            // Nothing new started meanwhile (another reply or a dictation).
            if st.reply.seq == seq && st.reply.stage == Stage::Idle && st.phase == Phase::Idle {
                drop(st);
                me.reply_emit(json!({"kind": "idle"}));
                me.d.ui.hide_overlay();
            }
        });
        Ok(())
    }

    /// Esc / 放弃: discard the session.
    pub fn reply_cancel(self: &Arc<Self>) {
        let _op = lock(&self.ops);
        self.reply_discard_locked();
    }

    /// Stops a running rewrite (or instruction recording); the reply stays as it was.
    pub fn reply_cancel_rewrite(&self) -> Result<(), String> {
        let _op = lock(&self.ops);
        let draft = {
            let mut st = lock(&self.st);
            let r = &mut st.reply;
            match r.stage {
                Stage::Rewriting => {
                    if let Some(t) = r.task.take() {
                        t.abort();
                    }
                }
                Stage::Listening => {
                    let _ = self.d.recorder.stop();
                }
                _ => return Err("reply: no rewrite running".into()),
            }
            r.rewrite_seq += 1;
            r.stage = Stage::Editing;
            r.draft.clone()
        };
        self.reply_emit(json!({"kind": "editing", "text": draft}));
        Ok(())
    }

    #[cfg(any(test, debug_assertions))]
    pub fn reply_stage(&self) -> Stage {
        lock(&self.st).reply.stage
    }

    #[cfg(test)]
    pub fn reply_draft(&self) -> String {
        lock(&self.st).reply.draft.clone()
    }

    /// The choices on screen as the overlay gets them (debug probe only).
    #[cfg(debug_assertions)]
    pub fn reply_choices_json(&self) -> Option<Value> {
        lock(&self.st).reply.analysis.as_ref().map(analysis_json)
    }

    #[cfg(test)]
    pub fn last_reply_line(&self) -> String {
        lock(&self.st).reply.last_line.clone()
    }

    /// Routes a dictation-hotkey press (`ops` and `st` held).
    pub(super) fn reply_route_press(self: &Arc<Self>, st: &mut State) -> Route {
        match st.reply.stage {
            Stage::Idle => Route::Dictate,
            Stage::Editing => Route::Instruction,
            Stage::Listening | Stage::Rewriting => Route::Ignore,
            Stage::Reading | Stage::Analyzing | Stage::Choices | Stage::Notice => {
                // Close the reply screen; the dictation returns to the chat window.
                if let Some(t) = st.reply.task.take() {
                    t.abort();
                }
                st.reply.seq += 1;
                st.reply.stage = Stage::Idle;
                st.reply.conv = None;
                st.reply.analysis = None;
                st.focus = st.reply.focus;
                self.d.ui.emit(UiEvent::Reply(json!({"kind": "idle"})));
                Route::Dictate
            }
        }
    }

    /// Dictation hotkey down with the edit box open: record an instruction (`ops` held).
    pub(super) fn reply_instruction_press(self: &Arc<Self>) {
        if let Err(e) = self.d.recorder.start() {
            crate::logging::warn(&format!("recorder start failed: {e}"));
            self.d.ui.emit(UiEvent::Error { message: overlay::mic_unavailable(self.d.backend.lang()).into() });
            return;
        }
        {
            let mut st = lock(&self.st);
            st.reply.stage = Stage::Listening;
            st.reply.pressed_at = Some(self.d.clock.now());
        }
        self.d.backend.warm_up(self.d.ui.clone());
        self.reply_emit(json!({"kind": "listening"}));
    }

    /// Dictation hotkey released while recording an instruction; false otherwise.
    /// Called with `ops` held.
    pub(super) fn reply_instruction_release(self: &Arc<Self>) -> bool {
        let (seq, rseq, held, draft) = {
            let mut st = lock(&self.st);
            if st.reply.stage != Stage::Listening {
                return false;
            }
            let held = st.reply.pressed_at.map(|t| self.d.clock.now().saturating_duration_since(t)).unwrap_or_default();
            st.reply.rewrite_seq += 1;
            (st.reply.seq, st.reply.rewrite_seq, held, st.reply.draft.clone())
        };
        let wav = match self.d.recorder.stop() {
            Ok(c) if held >= MIN_HOLD => prepare(&c),
            Ok(_) => None,
            Err(e) => {
                crate::logging::warn(&format!("recorder stop failed: {e}"));
                None
            }
        };
        let Some(wav) = wav else {
            // Too short or silent: back to the edit box, unchanged.
            lock(&self.st).reply.stage = Stage::Editing;
            self.reply_emit(json!({"kind": "editing", "text": draft}));
            return true;
        };
        lock(&self.st).reply.stage = Stage::Rewriting;
        self.reply_emit(json!({"kind": "rewriting"}));
        let me = self.clone();
        let h = self.rt.spawn(async move { me.reply_rewrite(seq, rseq, wav).await });
        let mut st = lock(&self.st);
        if st.reply.seq == seq && st.reply.rewrite_seq == rseq {
            st.reply.task = Some(h);
        } else {
            h.abort();
        }
        true
    }

    async fn reply_rewrite(self: Arc<Self>, seq: u64, rseq: u64, wav: Vec<u8>) {
        let ui_lang = self.d.backend.lang();
        let t0 = self.d.clock.now();
        let current = |r: &ReplyState| r.seq == seq && r.rewrite_seq == rseq && r.stage == Stage::Rewriting;
        let back = |me: &Arc<Self>, message: Option<&str>| {
            let draft = {
                let mut st = lock(&me.st);
                if !current(&st.reply) {
                    return;
                }
                st.reply.stage = Stage::Editing;
                st.reply.draft.clone()
            };
            me.reply_emit(json!({"kind": "editing", "text": draft, "message": message}));
        };
        let clients = match self.d.backend.clients(self.d.ui.clone()).await {
            Ok(c) => c,
            Err(e) => return back(&self, Some(&e)),
        };
        let instruction = match clients.asr.transcribe(&wav, &[]).await {
            Ok(t) => t.trim().to_string(),
            Err(e) => {
                crate::logging::warn(&format!("reply: instruction transcription failed: {e}"));
                String::new()
            }
        };
        if instruction.is_empty() {
            return back(&self, Some(overlay::instruction_unheard(ui_lang)));
        }
        let (message, draft, lang) = {
            let st = lock(&self.st);
            if !current(&st.reply) {
                return;
            }
            let r = &st.reply;
            (r.conv.as_ref().map(Conversation::target_text).unwrap_or_default(), r.draft.clone(), r.lang.unwrap_or(ui_lang))
        };
        let r = rewrite(&message, &draft, &instruction, lang, clients.cloud, clients.llm.as_ref()).await;
        let ms = self.d.clock.now().saturating_duration_since(t0).as_millis();
        match r {
            Ok(text) => {
                {
                    let mut st = lock(&self.st);
                    if !current(&st.reply) {
                        return; // cancelled or replaced: a late result is dropped
                    }
                    st.reply.draft = text.clone();
                    st.reply.stage = Stage::Editing;
                }
                crate::logging::info(&format!("reply_rewrite: ok ms={ms}"));
                self.reply_emit(json!({"kind": "rewritten", "text": text, "instruction": instruction}));
            }
            Err(e) => {
                crate::logging::warn(&format!("reply_rewrite: failed ms={ms}: {e}"));
                back(&self, Some(overlay::rewrite_failed(ui_lang)));
            }
        }
    }

    /// Level meter / auto-stop of an instruction recording; false when none runs.
    pub(super) fn reply_tick(self: &Arc<Self>) -> bool {
        let held = {
            let st = lock(&self.st);
            if st.reply.stage != Stage::Listening {
                return false;
            }
            st.reply.pressed_at.map(|t| self.d.clock.now().saturating_duration_since(t)).unwrap_or_default()
        };
        if held >= MAX_HOLD {
            self.release();
        } else {
            self.d.ui.emit(UiEvent::Listening { level: self.d.recorder.level() });
        }
        true
    }

    /// Discards a running reply session (`ops` held); false when there is none.
    pub(super) fn reply_discard_locked(self: &Arc<Self>) -> bool {
        let focus = {
            let mut st = lock(&self.st);
            let r = &mut st.reply;
            if r.stage == Stage::Idle {
                return false;
            }
            if let Some(t) = r.task.take() {
                t.abort();
            }
            if r.stage == Stage::Listening {
                let _ = self.d.recorder.stop();
            }
            r.seq += 1;
            r.stage = Stage::Idle;
            r.conv = None;
            r.analysis = None;
            r.draft.clear();
            r.focus
        };
        self.reply_emit(json!({"kind": "idle"}));
        self.d.ui.hide_overlay();
        self.d.focus.restore(focus);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::tests::*;
    use crate::overlay::UiEvent;
    use crate::platform::WindowInfo;
    use async_trait::async_trait;
    use futures::stream::{BoxStream, StreamExt};
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use vprompt_core::client::chat_stream::ChatStream;
    use vprompt_core::prompt::struct_prompt::ChatMessage;
    use vprompt_core::reply::conversation::{ChatSnapshot, RawItem};

    const TEAMS_HWND: WindowHandle = WindowHandle(4242);
    const MSG: &str = "这个需求周五前能上线吗？客户在催";

    /// Answers analysis and rewrite calls (told apart by the schema); records requests.
    struct ReplyChat {
        analysis_delay: Duration,
        rewrite_delay: Duration,
        replies: usize,
        /// Reply 3 asks the message back (the quality pass repairs it).
        echo: bool,
        repair_delay: Duration,
        /// Non-zero: the analysis streams in small chunks this far apart.
        chunk_delay: Duration,
        seen: Mutex<Vec<(String, String)>>,
    }
    impl ReplyChat {
        fn new() -> Arc<Self> {
            Self::with(Duration::ZERO, Duration::ZERO)
        }
        fn with(analysis_delay: Duration, rewrite_delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                analysis_delay,
                rewrite_delay,
                replies: 4,
                echo: false,
                repair_delay: Duration::ZERO,
                chunk_delay: Duration::ZERO,
                seen: Mutex::new(vec![]),
            })
        }
        fn echoing(repair_delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                analysis_delay: Duration::ZERO,
                rewrite_delay: Duration::ZERO,
                replies: 4,
                echo: true,
                repair_delay,
                chunk_delay: Duration::ZERO,
                seen: Mutex::new(vec![]),
            })
        }
        fn streaming(chunk_delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                analysis_delay: Duration::ZERO,
                rewrite_delay: Duration::ZERO,
                replies: 4,
                echo: false,
                repair_delay: Duration::ZERO,
                chunk_delay,
                seen: Mutex::new(vec![]),
            })
        }
        fn requests(&self, kind: &str) -> Vec<String> {
            self.seen.lock().unwrap().iter().filter(|(k, _)| k == kind).map(|(_, m)| m.clone()).collect()
        }
    }
    #[async_trait]
    impl ChatStream for ReplyChat {
        async fn stream(
            &self,
            m: &[ChatMessage],
            s: &Value,
            _n: usize,
        ) -> vprompt_core::client::Result<BoxStream<'static, vprompt_core::client::Result<String>>> {
            // The local analysis schema is an anyOf of stance plans; the repair
            // schema is one option; the rewrite schema is `{text}`.
            let analysis = s.to_string().contains("\"replies\"");
            let repair = !analysis && s["required"].to_string().contains("analysis");
            let all: String = m.iter().map(|x| x.content.as_str()).collect::<Vec<_>>().join("\n");
            let kind = if analysis { "analysis" } else if repair { "repair" } else { "rewrite" };
            self.seen.lock().unwrap().push((kind.into(), all));
            let body = if analysis {
                tokio::time::sleep(self.analysis_delay).await;
                // Distinct, clean replies, so the quality pass makes no repair call.
                let mut texts = ["好的，我[时间]前确认", "可以，前提是[条件]", "我先核对[进度]再回你", "手上排不开，换个人行吗"];
                if self.echo {
                    texts[2] = "我在确认，周五前能上线吗？";
                }
                let stances = ["accept", "conditional", "defer", "pushback"];
                let replies: Vec<Value> = (0..self.replies)
                    .map(|i| json!({"stance": stances[i % 4], "text": texts[i % texts.len()], "reason": "稳", "analysis": "效果"}))
                    .collect();
                json!({"intent": "催上线", "risk": {"level": "high", "reason": "承诺"}, "replies": replies}).to_string()
            } else if repair {
                tokio::time::sleep(self.repair_delay).await;
                json!({"text": "我先确认影响范围，[时间]前给你准话", "reason": "留出确认时间", "analysis": "不立刻承诺"}).to_string()
            } else {
                tokio::time::sleep(self.rewrite_delay).await;
                json!({"text": "改写后的回复"}).to_string()
            };
            if analysis && !self.chunk_delay.is_zero() {
                let chunks: Vec<String> =
                    body.chars().collect::<Vec<_>>().chunks(12).map(|c| c.iter().collect()).collect();
                let delay = self.chunk_delay;
                return Ok(futures::stream::iter(chunks)
                    .then(move |c| async move {
                        tokio::time::sleep(delay).await;
                        Ok(c)
                    })
                    .boxed());
            }
            Ok(futures::stream::iter(vec![Ok(body)]).boxed())
        }
    }

    fn item(texts: &[&str], class: &str) -> RawItem {
        RawItem { texts: texts.iter().map(|s| s.to_string()).collect(), class: class.into(), ..Default::default() }
    }

    fn teams_snapshot() -> ChatSnapshot {
        ChatSnapshot {
            items: vec![
                item(&["王经理", "10:30", "登录改版进度怎么样了？"], "fui-ChatMessage"),
                item(&["10:31", "在联调"], "fui-ChatMyMessage"),
                item(&["王经理", "10:32", MSG], "fui-ChatMessage"),
            ],
            ..Default::default()
        }
    }

    fn reply_rig(chat: Arc<ReplyChat>, process: &str) -> Rig {
        let r = rig_full(FakeCtx::new(vec![]), FakeAsr::new("语气再软一点", false), chat);
        *r.focus.info.lock().unwrap() = WindowInfo { process: process.into(), title: "Chat | Microsoft Teams".into() };
        r
    }

    fn kinds(r: &Rig) -> Vec<String> {
        r.ui.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Reply(v) => Some(v["kind"].as_str().unwrap_or("").to_string()),
                _ => None,
            })
            .collect()
    }

    fn last_reply(r: &Rig, kind: &str) -> Option<Value> {
        r.ui.events.lock().unwrap().iter().rev().find_map(|e| match e {
            UiEvent::Reply(v) if v["kind"] == kind => Some(v.clone()),
            _ => None,
        })
    }

    async fn press(r: &Rig) {
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.reply_press()).await.unwrap();
    }

    async fn to_choices(r: &Rig) {
        press(r).await;
        wait_until("choices", 5, || r.c.reply_stage() == Stage::Choices).await;
    }

    async fn instruction(r: &Rig) {
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        r.clock.advance(Duration::from_millis(1200));
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.release()).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reply_hotkey_is_inert_until_onboarding_finishes() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        r.c.set_hotkey_enabled(false);
        press(&r).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(kinds(&r).is_empty(), "{:?}", kinds(&r));
        assert!(r.chat.reads.lock().unwrap().is_empty());
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 0);
        assert!(r.ui.shows.lock().unwrap().is_empty());
        assert_eq!(r.c.reply_stage(), Stage::Idle);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn teams_conversation_is_read_and_analysed() {
        let chat = ReplyChat::new();
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        assert_eq!(*r.chat.reads.lock().unwrap(), vec![TEAMS_HWND]);
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 0, "no Ctrl+C when Teams was readable");
        assert_eq!(kinds(&r), vec!["reading", "analyzing", "partial", "choices"]);
        let q = last_reply(&r, "analyzing").unwrap();
        assert_eq!(q["quote"]["text"], MSG);
        assert_eq!(q["quote"]["author"], "王经理");
        assert_eq!(q["quote"]["time"], "10:32");
        let c = last_reply(&r, "choices").unwrap();
        assert_eq!(c["replies"].as_array().unwrap().len(), 4);
        assert_eq!(c["risk"]["level"], "high");
        assert_eq!(c["intent"], "催上线");
        // The analysis got the context, with the own message marked.
        let req = &chat.requests("analysis")[0];
        assert!(req.contains("[我 10:31] 在联调"), "{req}");
        // Listening overlay without focus first, then focused for the choices.
        assert_eq!(*r.ui.shows.lock().unwrap(), vec![false, true]);
        let line = r.c.last_reply_line();
        assert_eq!(line, "reply_assist: source=teams_uia msgs=3 risk=h choices=4 ms=0");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn other_apps_use_the_selection() {
        let r = reply_rig(ReplyChat::new(), "chrome.exe");
        r.focus.info.lock().unwrap().title = "Gmail - Google Chrome".into();
        *r.selection.text.lock().unwrap() = Some("Can you join the 3pm call with the client?".into());
        to_choices(&r).await;
        assert!(r.chat.reads.lock().unwrap().is_empty(), "UIA is only read for Teams");
        assert_eq!(last_reply(&r, "analyzing").unwrap()["quote"]["text"], "Can you join the 3pm call with the client?");
        assert!(r.c.last_reply_line().starts_with("reply_assist: source=selection msgs=1 "), "{}", r.c.last_reply_line());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unreadable_teams_falls_back_to_the_selection() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        // Only own messages visible: no target in the conversation.
        *r.chat.snap.lock().unwrap() = Some(ChatSnapshot { items: vec![item(&["10:31", "在联调"], "fui-ChatMyMessage")], ..Default::default() });
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        to_choices(&r).await;
        assert_eq!(r.chat.reads.lock().unwrap().len(), 1);
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 1);
        assert!(r.c.last_reply_line().contains("source=selection"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn teams_items_without_side_markers_are_not_trusted() {
        // No class markers (e.g. a Teams markup change): the newest item may be
        // the user's own reply, so the UIA result is not used at all.
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(ChatSnapshot {
            items: vec![item(&["王经理", "10:30", MSG], ""), item(&["10:31", "我看一下"], "")],
            ..Default::default()
        });
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        to_choices(&r).await;
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 1);
        let q = last_reply(&r, "analyzing").unwrap();
        assert_eq!(q["quote"]["text"], MSG);
        assert!(q["quote"]["author"].is_null(), "no author is claimed for a selection");
        assert!(r.c.last_reply_line().contains("source=selection"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ctrl_c_is_aimed_at_the_window_of_the_press() {
        let r = reply_rig(ReplyChat::new(), "chrome.exe");
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        to_choices(&r).await;
        assert_eq!(*r.selection.targets.lock().unwrap(), vec![TEAMS_HWND]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_press_while_reading_is_ignored() {
        let r = reply_rig(ReplyChat::new(), "chrome.exe");
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        *r.selection.delay.lock().unwrap() = Duration::from_millis(300);
        press(&r).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        press(&r).await;
        wait_until("choices", 5, || r.c.reply_stage() == Stage::Choices).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 1, "one copy at a time");
        assert_eq!(kinds(&r).iter().filter(|k| *k == "reading").count(), 1, "{:?}", kinds(&r));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_uia_read_does_not_disable_uia() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        r.chat.panic.store(true, Ordering::SeqCst);
        to_choices(&r).await;
        assert!(r.c.last_reply_line().contains("source=selection"));
        // The next press reads Teams again.
        r.chat.panic.store(false, Ordering::SeqCst);
        to_choices(&r).await;
        assert_eq!(r.chat.reads.lock().unwrap().len(), 2);
        assert!(r.c.last_reply_line().contains("source=teams_uia"), "{}", r.c.last_reply_line());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stuck_uia_read_is_not_started_twice() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        // Longer than the (test) UIA timeout: the read is abandoned, the selection used.
        *r.chat.delay.lock().unwrap() = UIA_TIMEOUT * 4;
        *r.selection.text.lock().unwrap() = Some(MSG.into());
        to_choices(&r).await;
        assert!(r.c.last_reply_line().contains("source=selection"));
        // A new press while that read is still running skips UIA.
        to_choices(&r).await;
        assert_eq!(r.chat.reads.lock().unwrap().len(), 1);
        assert_eq!(r.selection.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_to_answer_shows_the_hint_and_stops() {
        let r = reply_rig(ReplyChat::new(), "notepad.exe");
        press(&r).await;
        // The notice emit is the last write (stage and log line come first).
        wait_until("notice", 5, || last_reply(&r, "notice").is_some()).await;
        assert_eq!(r.c.reply_stage(), Stage::Notice);
        let n = last_reply(&r, "notice").unwrap();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(n["message"], "先选中对方的消息再按 Ctrl+Alt+R");
        #[cfg(target_os = "macos")]
        assert_eq!(n["message"], "先选中对方的消息再按 ⌃⌥R");
        assert_eq!(r.backend.calls.load(Ordering::SeqCst), 0, "no model call");
        assert_eq!(r.c.last_reply_line(), "reply_assist: source=none msgs=0 risk=na choices=0 ms=0");
        // Esc closes it and gives focus back.
        r.c.reply_cancel();
        assert_eq!(r.c.reply_stage(), Stage::Idle);
        assert!(r.ui.hides.load(Ordering::SeqCst) >= 1);
        assert_eq!(r.focus.restored.lock().unwrap().last(), Some(&TEAMS_HWND));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pick_edit_and_copy_returns_focus_to_the_chat() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        assert!(r.c.reply_pick(7).is_err());
        assert_eq!(r.c.reply_pick(1).unwrap(), "可以，前提是[条件]");
        assert_eq!(r.c.reply_stage(), Stage::Editing);
        r.c.reply_back().unwrap();
        assert_eq!(r.c.reply_stage(), Stage::Choices);
        r.c.reply_pick(2).unwrap();
        r.c.reply_set_draft("我下午三点前确认".into());
        r.c.reply_copy("我下午三点前确认".into()).unwrap();
        assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some("我下午三点前确认"));
        assert_eq!(r.focus.restored.lock().unwrap().last(), Some(&TEAMS_HWND));
        assert!(kinds(&r).contains(&"copied".to_string()));
        wait_until("hidden", 3, || r.ui.hides.load(Ordering::SeqCst) >= 1).await;
        assert_eq!(r.c.reply_stage(), Stage::Idle);
        // A copy needs something on screen.
        assert!(r.c.reply_copy("x".into()).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spoken_instruction_rewrites_the_reply_without_dictating() {
        let chat = ReplyChat::new();
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        r.c.reply_pick(0).unwrap();
        r.c.reply_set_draft("可以，周五上线".into());
        instruction(&r).await;
        wait_until("rewritten", 5, || kinds(&r).contains(&"rewritten".to_string())).await;
        let w = last_reply(&r, "rewritten").unwrap();
        assert_eq!(w["text"], "改写后的回复");
        assert_eq!(w["instruction"], "语气再软一点");
        assert_eq!(r.c.reply_draft(), "改写后的回复");
        assert_eq!(r.c.reply_stage(), Stage::Editing);
        let req = &chat.requests("rewrite")[0];
        assert!(req.contains("<reply>可以，周五上线</reply>"), "{req}");
        assert!(req.contains("<instruction>语气再软一点</instruction>"), "{req}");
        assert!(req.contains(MSG), "{req}");
        // The transcript was an instruction, not dictation: no pipeline run, no paste text.
        assert!(!r.ui.names().iter().any(|n| n.starts_with("pipeline:")), "{:?}", r.ui.names());
        assert!(!r.ui.names().contains(&"phase:listening".to_string()));
        assert!(r.clip.text.lock().unwrap().is_none());
        let k = kinds(&r);
        let pos = |n: &str| k.iter().position(|x| x == n).unwrap();
        assert!(pos("listening") < pos("rewriting") && pos("rewriting") < pos("rewritten"), "{k:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rewrite_can_be_cancelled_and_its_late_result_is_ignored() {
        let r = reply_rig(ReplyChat::with(Duration::ZERO, Duration::from_millis(400)), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        r.c.reply_pick(0).unwrap();
        r.c.reply_set_draft("原来的回复".into());
        instruction(&r).await;
        assert_eq!(r.c.reply_stage(), Stage::Rewriting);
        // Busy: copy and pick are refused while it rewrites.
        assert!(r.c.reply_copy("原来的回复".into()).is_err());
        assert!(r.c.reply_back().is_err());
        r.c.reply_cancel_rewrite().unwrap();
        assert_eq!(r.c.reply_stage(), Stage::Editing);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!kinds(&r).contains(&"rewritten".to_string()), "{:?}", kinds(&r));
        assert_eq!(r.c.reply_draft(), "原来的回复");
        r.c.reply_copy("原来的回复".into()).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_press_replaces_a_running_analysis() {
        let r = reply_rig(ReplyChat::with(Duration::from_millis(300), Duration::ZERO), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        press(&r).await;
        wait_until("analyzing", 5, || r.c.reply_stage() == Stage::Analyzing).await;
        press(&r).await;
        wait_until("choices", 5, || r.c.reply_stage() == Stage::Choices).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(kinds(&r).iter().filter(|k| *k == "choices").count(), 1, "{:?}", kinds(&r));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failing_reply_is_repaired_before_the_choices_show() {
        let chat = ReplyChat::echoing(Duration::ZERO);
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        // Repairs are a cloud feature (each costs seconds on a local model).
        r.backend.cloud.store(true, Ordering::SeqCst);
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        assert_eq!(chat.requests("repair").len(), 1);
        assert_eq!(kinds(&r), vec!["reading", "analyzing", "partial", "choices"], "one choices event, after the repair");
        let c = last_reply(&r, "choices").unwrap();
        assert_eq!(c["replies"][2]["text"], "我先确认影响范围，[时间]前给你准话");
        assert_eq!(c["replies"][2]["stance"], "defer");
        assert_eq!(c["replies"][0]["stance"], "accept");
        assert_eq!(r.c.reply_pick(2).unwrap(), "我先确认影响范围，[时间]前给你准话");
        assert_eq!(r.c.last_reply_line(), "reply_assist: source=teams_uia msgs=3 risk=h choices=4 ms=0");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn discard_during_a_repair_drops_the_late_result() {
        let chat = ReplyChat::echoing(Duration::from_millis(300));
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        r.backend.cloud.store(true, Ordering::SeqCst);
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        press(&r).await;
        wait_until("repair", 5, || !chat.requests("repair").is_empty()).await;
        r.c.reply_cancel();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(r.c.reply_stage(), Stage::Idle);
        assert!(!kinds(&r).contains(&"choices".to_string()), "{:?}", kinds(&r));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replies_show_while_the_analysis_streams_and_can_be_picked_early() {
        let chat = ReplyChat::streaming(Duration::from_millis(25));
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        press(&r).await;
        let first = || last_reply(&r, "partial").is_some_and(|p| !p["replies"].as_array().unwrap().is_empty());
        wait_until("first reply", 5, first).await;
        assert_eq!(r.c.reply_stage(), Stage::Analyzing, "still streaming");
        let p = last_reply(&r, "partial").unwrap();
        assert_eq!(p["intent"], "催上线");
        assert_eq!(p["risk"]["level"], "high");
        assert_eq!(p["replies"][0]["text"], "好的，我[时间]前确认");
        // Picked before the analysis ends: the rest is dropped.
        assert_eq!(r.c.reply_pick(0).unwrap(), "好的，我[时间]前确认");
        assert_eq!(r.c.reply_stage(), Stage::Editing);
        assert!(r.c.reply_pick(3).is_err(), "only while choosing");
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(r.c.reply_stage(), Stage::Editing);
        assert!(!kinds(&r).contains(&"choices".to_string()), "{:?}", kinds(&r));
        // The test model writes intent and risk first, so the risk is known.
        assert!(r.c.last_reply_line().starts_with("reply_assist: source=teams_uia msgs=3 risk=h choices="), "{}", r.c.last_reply_line());
        // Back shows the replies that were there.
        r.c.reply_back().unwrap();
        assert_eq!(r.c.reply_stage(), Stage::Choices);
        assert_eq!(r.c.reply_pick(0).unwrap(), "好的，我[时间]前确认");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_reply_that_is_not_picked_early_ends_in_the_choices() {
        let chat = ReplyChat::streaming(Duration::from_millis(5));
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        let k = kinds(&r);
        let partials = k.iter().filter(|x| *x == "partial").count();
        assert!(partials >= 5, "intent, risk and each reply: {k:?}");
        assert_eq!(k.last().map(String::as_str), Some("choices"));
        assert_eq!(last_reply(&r, "choices").unwrap()["replies"].as_array().unwrap().len(), 4);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_local_failing_reply_is_dropped_without_a_repair_call() {
        let chat = ReplyChat::echoing(Duration::ZERO);
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        assert!(chat.requests("repair").is_empty());
        let c = last_reply(&r, "choices").unwrap();
        let texts: Vec<&str> = c["replies"].as_array().unwrap().iter().map(|x| x["text"].as_str().unwrap()).collect();
        assert_eq!(texts.len(), 3);
        assert!(!texts.contains(&"我在确认，周五前能上线吗？"), "{texts:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn discard_drops_a_late_analysis() {
        let r = reply_rig(ReplyChat::with(Duration::from_millis(300), Duration::ZERO), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        press(&r).await;
        wait_until("analyzing", 5, || r.c.reply_stage() == Stage::Analyzing).await;
        r.c.reply_cancel();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(r.c.reply_stage(), Stage::Idle);
        assert!(!kinds(&r).contains(&"choices".to_string()));
        assert_eq!(r.focus.restored.lock().unwrap().last(), Some(&TEAMS_HWND));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reply_hotkey_while_picking_closes_the_picker_and_reads_the_chat() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        // Dictation hotkey over Teams: the picker opens and takes focus.
        let c = r.c.clone();
        tokio::task::spawn_blocking(move || c.press()).await.unwrap();
        assert_eq!(r.c.phase(), Phase::Picking);
        *r.focus.fg.lock().unwrap() = OVERLAY_HWND;
        press(&r).await;
        assert_eq!(r.c.phase(), Phase::Idle, "picker closed");
        assert_eq!(r.rec.stopped.load(Ordering::SeqCst), 0, "nothing was recording");
        wait_until("choices", 5, || r.c.reply_stage() == Stage::Choices).await;
        // The Teams window the user came from was read, not the overlay.
        assert_eq!(*r.chat.reads.lock().unwrap(), vec![TEAMS_HWND]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dictation_on_the_choices_screen_closes_the_reply_and_dictates() {
        let r = reply_rig(ReplyChat::new(), "ms-teams.exe");
        *r.chat.snap.lock().unwrap() = Some(teams_snapshot());
        to_choices(&r).await;
        instruction(&r).await;
        assert_eq!(r.c.reply_stage(), Stage::Idle);
        assert!(kinds(&r).contains(&"idle".to_string()));
        assert!(r.ui.names().contains(&"phase:picking".to_string()), "normal dictation (picker) opened");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cloud_analysis_is_redacted_and_logs_carry_no_text() {
        let chat = ReplyChat::new();
        let r = reply_rig(chat.clone(), "ms-teams.exe");
        r.backend.cloud.store(true, Ordering::SeqCst);
        let mut snap = teams_snapshot();
        snap.items[2].texts[2] = format!("{MSG} password=hunter2secret99");
        *r.chat.snap.lock().unwrap() = Some(snap);
        to_choices(&r).await;
        let req = &chat.requests("analysis")[0];
        assert!(!req.contains("hunter2secret99"), "{req}");
        let line = r.c.last_reply_line();
        for banned in ["需求", "王经理", "回复", "催上线", "hunter2"] {
            assert!(!line.contains(banned), "{line}");
        }
    }
}
