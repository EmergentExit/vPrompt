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
