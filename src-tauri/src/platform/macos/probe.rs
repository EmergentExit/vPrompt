//! Debug-only live probes started by app flags (never in release builds).
//!
//! `--probe-paste <pid>`: puts a fixed probe text on the clipboard, restores
//! `<pid>` and runs the real `paste_into`; logs only the outcome.
//! `--probe-copy <pid>`: runs the real `copy_selection` (real clipboard, real
//! Cmd+C) while `<pid>` is frontmost; logs the selection's length and whether the
//! clipboard was put back, never the text.
//! `--probe-terminal <pid>`: reads that terminal window (20 lines) through the real
//! reader and logs source, char count and whether the probe marker was found, never
//! the text. AX only unless `--probe-terminal-script` is given (AppleScript can
//! raise an Automation prompt).
//! `--probe-front <secs>`: logs, every 250 ms from a worker thread, the frontmost
//! pid as `RealSys` (NSWorkspace) sees it next to LaunchServices' answer, to
//! check that NSWorkspace is not stale in the running app. Posts no events.
//! `--probe-overlay`: sends the dictation hotkey's Press message to the hotkey
//! worker (no key event), logs whether the overlay is visible / key and vPrompt
//! active, then cancels through the controller and logs who is in front and
//! whether vPrompt is hidden; repeats the press/cancel once (recovery from the
//! hidden state), then opens Settings and logs its state.
//! `--probe-reply <file>` (see app.rs) uses `select_probe_document` first.
//! `--probe-insert` (see app.rs, with `VPROMPT_DEBUG_WAV` as the recording):
//! the whole insert-first flow in the probe's own field (`--probe-insert-app`:
//! TextEdit's `INSERT_PROBE_DOC`, Safari's `INSERT_PROBE_PAGE` or the note
//! starting with `INSERT_PROBE_NOTE`) with the real overlay, AX and paste; logs the
//! document's text, the overlay's frame and who has the keyboard focus.
//! `--probe-drag` (see app.rs): the picker at the caret, a mouse drag of the
//! overlay's own top strip (`drag_mouse`), then the picker without a caret
//! (Finder in front) and at the caret again; logs the stored position and frames.

use std::time::Duration;

use super::focus::{MacFocus, MacSys, RealSys};
use crate::overlay::PasteOutcome;
use crate::platform::{Clipboard, Focus, WindowHandle};

/// The number after `flag` in `argv`, if any.
pub fn flag_value(argv: &[String], flag: &str) -> Option<u32> {
    let i = argv.iter().position(|a| a == flag)?;
    argv.get(i + 1)?.parse().ok()
}

pub fn paste(pid: u32) -> PasteOutcome {
    if let Err(e) = super::clipboard::MacClipboard.set_text(super::PASTE_PROBE_TEXT) {
        crate::logging::warn(&format!("probe-paste: clipboard: {e}"));
    }
    let h = WindowHandle::mac(pid, 0);
    MacFocus.restore(h);
    MacFocus.paste_into(h)
}

/// (chars of the selection, clipboard restored to its exact prior snapshot).
pub fn copy(pid: u32) -> (usize, bool) {
    use crate::platform::ClipboardStore;
    let clip = super::clipboard_store::MacClipboardStore;
    let before = clip.snapshot().ok();
    let is_target = || RealSys.frontmost_pid() == Some(pid);
    let text = crate::selection::copy_selection(
        &clip,
        &super::keys::MacKeys,
        crate::selection::Timing::default(),
        &is_target,
    );
    let restored = before.is_some() && clip.snapshot().ok() == before;
    (text.map_or(0, |t| t.chars().count()), restored)
}

/// (source, chars, marker found) of the terminal window of `pid`.
pub fn terminal(pid: u32, allow_script: bool) -> (&'static str, usize, bool) {
    use super::terminal_ax::{Source, read_terminal};
    let (text, source) = read_terminal(WindowHandle::mac(pid, 0), 20, allow_script);
    let source = match source {
        Source::Ax => "ax",
        Source::Script => "script",
        Source::None => "none",
    };
    let text = text.unwrap_or_default();
    (source, text.chars().count(), text.contains("vprompt-terminal-probe"))
}

fn ls_front_pid() -> Option<u32> {
    let run = |args: &[&str]| {
        let o = std::process::Command::new("lsappinfo").args(args).output().ok()?;
        Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let asn = run(&["front"])?;
    run(&["info", "-only", "pid", &asn])?.rsplit('=').next()?.trim().parse().ok()
}

pub fn front(secs: u32) {
    for _ in 0..secs * 4 {
        crate::logging::info(&format!("probe-front: ns={:?} ls={:?}", RealSys.frontmost_pid(), ls_front_pid()));
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// State of the window `label` and of the app, read on the main thread.
/// Runs `js` in the window; its result as a JSON string.
pub fn eval_json<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, js: &str) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    w.eval_with_callback(js, move |out| {
        let _ = tx.send(out);
    })
    .ok()?;
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

pub fn window_state<R: tauri::Runtime>(h: &tauri::AppHandle<R>, label: &str) -> Option<super::window::ProbeState> {
    use tauri::Manager;
    let w = h.get_webview_window(label)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let win = w.clone();
    w.run_on_main_thread(move || {
        let _ = tx.send(super::window::probe_state(&win));
    })
    .ok()?;
    rx.recv_timeout(Duration::from_secs(3)).ok().flatten()
}

/// Title of the only TextEdit document the reply probe may touch.
pub const REPLY_PROBE_DOC: &str = "vprompt-reply-probe";

/// Activates TextEdit and selects all text of its focused window, only when
/// that window is the probe's own document (`REPLY_PROBE_DOC`). Uses AX only,
/// no key events. Returns whether TextEdit is in front with the text selected.
pub fn select_probe_document() -> bool {
    use super::ax;
    let Some(pid) = super::focus::pid_of_bundle("com.apple.TextEdit") else {
        crate::logging::warn("probe-reply: TextEdit is not running");
        return false;
    };
    MacFocus.restore(WindowHandle::mac(pid, 0));
    std::thread::sleep(Duration::from_millis(800));
    let app = ax::app_element(pid as i32);
    let title = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle")).unwrap_or_default();
    if !title.starts_with(REPLY_PROBE_DOC) {
        crate::logging::warn("probe-reply: TextEdit's front window is not the probe document");
        return false;
    }
    let selected = ax::focused_element(&app).is_some_and(|el| ax::select_all_text(&el));
    std::thread::sleep(Duration::from_millis(300));
    selected && RealSys.frontmost_pid() == Some(pid)
}

/// The frontmost pid and whether it is TextEdit.
pub fn front_textedit() -> (Option<u32>, bool) {
    let pid = super::focus::frontmost_pid();
    let te = pid.and_then(super::focus::bundle_id).as_deref() == Some("com.apple.TextEdit");
    (pid, te)
}

/// `--probe-record <secs>`: records `secs` seconds from the default input through the
/// real recorder and logs the mic permission, the stream format and level statistics
/// (sample count vs expected, exact zeros, peak, RMS, loudest 20 ms frame, and whether
/// the flow would drop it as "no speech", and the quiet-input boost outcome). Logs numbers only, never audio; nothing is
/// saved.
pub fn record(secs: u32) -> String {
    use crate::audio_proc::{TARGET_RATE, boost_quiet, to_mono_16k, too_short};
    use crate::platform::Recorder;
    use crate::platform::audio::CpalRecorder;
    let mic = super::permissions::mic_access();
    let mut r = CpalRecorder::new(None);
    if let Err(e) = r.start() {
        return format!("mic={mic:?} start failed: {e}");
    }
    std::thread::sleep(Duration::from_secs(secs as u64));
    let c = match r.stop() {
        Ok(c) => c,
        Err(e) => return format!("mic={mic:?} stop failed: {e}"),
    };
    let n = c.samples.len();
    let expected = secs as usize * c.rate as usize * c.channels as usize;
    let zeros = c.samples.iter().filter(|x| **x == 0.0).count();
    let peak = c.samples.iter().fold(0f32, |m, x| m.max(x.abs()));
    let rms = (c.samples.iter().map(|x| x * x).sum::<f32>() / n.max(1) as f32).sqrt();
    let mono = to_mono_16k(&c);
    let frame = (TARGET_RATE as usize / 50).max(1);
    let loudest = mono
        .chunks(frame)
        .map(|f| (f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32).sqrt())
        .fold(0f32, f32::max);
    let dropped = too_short(&mono, TARGET_RATE);
    let boost = if dropped {
        match boost_quiet(&mono, TARGET_RATE) {
            Some((b, g)) => format!("gain={g:.1} kept_after_boost={}", !too_short(&b, TARGET_RATE)),
            None => "not boosted (no speech dynamics)".to_string(),
        }
    } else {
        "not needed".to_string()
    };
    format!(
        "mic={mic:?} rate={} channels={} samples={n} expected={expected} zeros={zeros} peak={peak:.5} rms={rms:.6} loudest_frame_rms={loudest:.5} dropped_as_no_speech={dropped} boost: {boost}",
        c.rate,
        c.channels
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_flags_parse() {
        let argv: Vec<String> = ["vprompt", "--probe-paste", "123"].iter().map(|s| s.to_string()).collect();
        assert_eq!(flag_value(&argv, "--probe-paste"), Some(123));
        assert_eq!(flag_value(&argv, "--probe-front"), None);
        let argv: Vec<String> = ["vprompt", "--probe-paste"].iter().map(|s| s.to_string()).collect();
        assert_eq!(flag_value(&argv, "--probe-paste"), None);
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn insert_target_comes_from_its_flag() {
        assert_eq!(InsertTarget::from_args(&args(&["vprompt", "--probe-insert"])), Ok(InsertTarget::TextEdit));
        let pick = |name: &str| InsertTarget::from_args(&args(&["vprompt", "--probe-insert", "--probe-insert-app", name]));
        assert_eq!(pick("textedit"), Ok(InsertTarget::TextEdit));
        assert_eq!(pick("safari"), Ok(InsertTarget::Safari));
        assert_eq!(pick("Notes"), Ok(InsertTarget::Notes));
        assert!(pick("wechat").is_err());
        assert!(InsertTarget::from_args(&args(&["vprompt", "--probe-insert-app"])).is_err());
    }

    #[test]
    fn insert_target_types_only_into_its_own_field() {
        use InsertTarget::*;
        assert!(TextEdit.is_probe_field("vprompt-insert-probe.txt", "anything"));
        assert!(!TextEdit.is_probe_field("Untitled", "vprompt-insert-probe"));
        assert!(Safari.is_probe_field("vprompt-web-insert", ""));
        assert!(!Safari.is_probe_field("vprompt-web-probe-pw", ""));
        assert!(!Safari.is_probe_field("Some site", "vprompt-web-insert"));
        // Notes names its window after the app, not the note: the note's own first line counts.
        assert!(Notes.is_probe_field("Notes", "vprompt-notes-probe\nProbe start: x"));
        assert!(!Notes.is_probe_field("vprompt-notes-probe", "Shopping list"));
        assert!(!Notes.is_probe_field("Notes", "my notes about vprompt-notes-probe"));
    }

    #[test]
    fn the_test_note_keeps_its_first_line() {
        assert_eq!(InsertTarget::TextEdit.base_text("Probe start: "), "Probe start: ");
        assert_eq!(InsertTarget::Safari.base_text("Probe start: "), "Probe start: ");
        assert_eq!(InsertTarget::Notes.base_text("Probe start: "), "vprompt-notes-probe\nProbe start: ");
    }
}

/// ID of the Space on screen (private CGS call, debug probes only; 0 when unavailable).
pub fn active_space() -> u64 {
    type MainConn = unsafe extern "C" fn() -> i32;
    type ActiveSpace = unsafe extern "C" fn(i32) -> u64;
    // SAFETY: looked up by name in CoreGraphics; both are long-standing private
    // functions with these C signatures, called only when found.
    unsafe {
        let lib = libc::dlopen(c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return 0;
        }
        let conn = libc::dlsym(lib, c"CGSMainConnectionID".as_ptr());
        let act = libc::dlsym(lib, c"CGSGetActiveSpace".as_ptr());
        if conn.is_null() || act.is_null() {
            return 0;
        }
        let conn: MainConn = std::mem::transmute(conn);
        let act: ActiveSpace = std::mem::transmute(act);
        act(conn())
    }
}

/// `VPROMPT_DEBUG_WAV` (debug builds): the recording comes from this WAV file
/// instead of the microphone, so `--probe-insert` runs the real flow.
pub struct WavSource {
    samples: Vec<f32>,
    rate: u32,
    channels: u16,
}

impl WavSource {
    pub fn open(p: &std::path::Path) -> Result<Self, String> {
        let mut r = hound::WavReader::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let spec = r.spec();
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>().map(|s| s.map(|s| s as f32 / max)).collect::<Result<_, _>>()
            }
            hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        }
        .map_err(|e| e.to_string())?;
        Ok(Self { samples, rate: spec.sample_rate, channels: spec.channels })
    }
}

impl crate::flow::AudioSource for WavSource {
    fn start(&self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&self) -> Result<crate::platform::Captured, String> {
        Ok(crate::platform::Captured { samples: self.samples.clone(), rate: self.rate, channels: self.channels })
    }
    fn level(&self) -> f32 {
        0.1
    }
}

/// Title of the only TextEdit document the insert probe may type into.
pub const INSERT_PROBE_DOC: &str = "vprompt-insert-probe";
/// Title of the local test page whose text area the insert probe may type into.
pub const INSERT_PROBE_PAGE: &str = "vprompt-web-insert";
/// First line of the only note the insert probe may type into.
pub const INSERT_PROBE_NOTE: &str = "vprompt-notes-probe";

/// Where `--probe-insert` types: TextEdit's probe document, the test page in
/// Safari or the test note in Notes (`--probe-insert-app textedit|safari|notes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertTarget {
    TextEdit,
    Safari,
    Notes,
}

impl InsertTarget {
    /// The target named after `--probe-insert-app`; TextEdit without the flag.
    pub fn from_args(argv: &[String]) -> Result<Self, String> {
        let Some(i) = argv.iter().position(|a| a == "--probe-insert-app") else {
            return Ok(Self::TextEdit);
        };
        match argv.get(i + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("textedit") => Ok(Self::TextEdit),
            Some("safari") => Ok(Self::Safari),
            Some("notes") => Ok(Self::Notes),
            other => Err(format!("--probe-insert-app: unknown target {other:?}")),
        }
    }

    pub fn bundle_id(self) -> &'static str {
        match self {
            Self::TextEdit => "com.apple.TextEdit",
            Self::Safari => "com.apple.Safari",
            Self::Notes => "com.apple.Notes",
        }
    }

    /// Whether the front window `title` and the focused field's `text` are the
    /// probe's own. Notes titles its window after the app, so the note's own
    /// first line is what counts there.
    pub fn is_probe_field(self, title: &str, text: &str) -> bool {
        match self {
            Self::TextEdit => title.starts_with(INSERT_PROBE_DOC),
            Self::Safari => title.starts_with(INSERT_PROBE_PAGE),
            Self::Notes => text.lines().next() == Some(INSERT_PROBE_NOTE),
        }
    }

    /// The field's text at the start of a round; the test note keeps its first line.
    pub fn base_text(self, text: &str) -> String {
        match self {
            Self::Notes => format!("{INSERT_PROBE_NOTE}\n{text}"),
            _ => text.to_string(),
        }
    }
}

/// Brings the target's probe field to the front, sets its text and puts the
/// caret at the end (AX only, no key events). The front window's handle when
/// the focused field is the probe's own and not a password field.
pub fn insert_probe_field(target: InsertTarget, text: &str) -> Option<WindowHandle> {
    use super::ax;
    let Some(pid) = super::focus::pid_of_bundle(target.bundle_id()) else {
        crate::logging::warn(&format!("probe-insert: {target:?} is not running"));
        return None;
    };
    MacFocus.restore(WindowHandle::mac(pid, 0));
    std::thread::sleep(Duration::from_millis(800));
    let app = ax::app_element(pid as i32);
    let title = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle")).unwrap_or_default();
    let el = ax::focused_element(&app);
    let current = el.as_ref().and_then(|e| ax::string_attr(e, "AXValue")).unwrap_or_default();
    let Some(el) = el.filter(|e| target.is_probe_field(&title, &current) && !super::text_field::is_password(e)) else {
        crate::logging::warn(&format!("probe-insert: {target:?}'s focused field is not the probe's own"));
        return None;
    };
    let text = target.base_text(text);
    let end = text.encode_utf16().count();
    if !ax::set_string_attr(&el, "AXValue", &text) || !ax::set_range_attr(&el, "AXSelectedTextRange", (end, 0)) {
        crate::logging::warn(&format!("probe-insert: {target:?}: could not set the probe text"));
        return None;
    }
    std::thread::sleep(Duration::from_millis(200));
    let h = MacFocus.foreground();
    (h.pid() == pid).then_some(h)
}

/// TextEdit's probe document (`insert_probe_field` for TextEdit).
pub fn insert_probe_document(text: &str) -> Option<WindowHandle> {
    insert_probe_field(InsertTarget::TextEdit, text)
}

/// The probe document's text (it is the probe's own text, so it may be logged).
pub fn probe_document_text(h: WindowHandle) -> String {
    use crate::platform::TextField;
    super::text_field::MacTextField.read(h).map(|f| f.text).unwrap_or_else(|| "<unreadable>".into())
}

/// Height of the main screen in points (the flip between Cocoa and the top-left system).
pub fn primary_screen_height() -> f64 {
    #[repr(C)]
    #[allow(dead_code)] // only the height is read
    struct CgRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CgRect;
    }
    unsafe { CGDisplayBounds(CGMainDisplayID()) }.h
}

/// Drags with the left button from `from` to `to` (global points, top-left
/// system) in small steps, like a hand would. Mouse events only, for the drag
/// probe over vPrompt's own overlay (the caller checks it is there).
pub fn drag_mouse(from: (f64, f64), to: (f64, f64)) -> bool {
    use super::focus::cg;
    #[repr(C)]
    struct CgPoint {
        x: f64,
        y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateMouseEvent(source: cg::Ref, kind: u32, at: CgPoint, button: u32) -> cg::Ref;
    }
    // kCGEventMouseMoved, LeftMouseDown, LeftMouseDragged, LeftMouseUp
    const MOVED: u32 = 5;
    const DOWN: u32 = 1;
    const DRAGGED: u32 = 6;
    const UP: u32 = 2;
    let post = |kind: u32, p: (f64, f64)| unsafe {
        let e = CGEventCreateMouseEvent(std::ptr::null_mut(), kind, CgPoint { x: p.0, y: p.1 }, 0);
        if e.is_null() {
            return false;
        }
        cg::CGEventPost(cg::HID_EVENT_TAP, e);
        cg::CFRelease(e);
        true
    };
    if !post(MOVED, from) {
        return false;
    }
    std::thread::sleep(Duration::from_millis(150));
    post(DOWN, from);
    // The page asks for the window drag over IPC: let it start first.
    std::thread::sleep(Duration::from_millis(400));
    let steps = 12;
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        post(DRAGGED, (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t));
        std::thread::sleep(Duration::from_millis(40));
    }
    std::thread::sleep(Duration::from_millis(150));
    post(UP, to)
}

/// The process that has the keyboard focus, by the system-wide AX query.
pub fn key_focus_pid() -> Option<u32> {
    super::ax::system_focused_element().and_then(|e| super::ax::pid_of(&e))
}
