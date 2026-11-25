//! Debug-only live probes started by app flags (never in release builds).
//!
//! `--probe-paste <pid>`: puts a fixed probe text on the clipboard, restores
//! `<pid>` and runs the real `paste_into`; logs only the outcome.
//! `--probe-front <secs>`: logs, every 250 ms from a worker thread, the frontmost
//! pid as `RealSys` (NSWorkspace) sees it next to LaunchServices' answer, to
//! check that NSWorkspace is not stale in the running app. Posts no events.

use std::time::Duration;

use super::focus::{MacFocus, MacSys, RealSys};
use crate::overlay::PasteOutcome;
use crate::platform::{Clipboard, Focus, WindowHandle};

pub const PROBE_TEXT: &str = "vPrompt paste probe 粘贴测试";

/// The number after `flag` in `argv`, if any.
pub fn flag_value(argv: &[String], flag: &str) -> Option<u32> {
    let i = argv.iter().position(|a| a == flag)?;
    argv.get(i + 1)?.parse().ok()
}

pub fn paste(pid: u32) -> PasteOutcome {
    if let Err(e) = super::clipboard::MacClipboard.set_text(PROBE_TEXT) {
        crate::logging::warn(&format!("probe-paste: clipboard: {e}"));
    }
    let h = WindowHandle::mac(pid, 0);
    MacFocus.restore(h);
    MacFocus.paste_into(h)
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
