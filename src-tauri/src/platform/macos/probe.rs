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

/// The frontmost pid and whether it is TextEdit.
pub fn front_textedit() -> (Option<u32>, bool) {
    let pid = super::focus::frontmost_pid();
    let te = pid.and_then(super::focus::bundle_id).as_deref() == Some("com.apple.TextEdit");
    (pid, te)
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
