//! Terminal text on macOS: Accessibility first, AppleScript as a bounded fallback.
//!
//! Supported: Terminal.app and iTerm2. Any other app (or any error) gives None.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{ax, focus};
use crate::platform::{TerminalReader, WindowHandle, last_lines};

const TERMINAL: &str = "com.apple.Terminal";
const ITERM2: &str = "com.googlecode.iterm2";
/// Upper bound on AX nodes visited while looking for the text area.
const MAX_NODES: usize = 2000;
/// Total time budget for the AX search (each AX call has its own 0.5 s timeout).
const AX_DEADLINE: Duration = Duration::from_millis(1500);
/// The AppleScript fallback never blocks longer than this.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) fn is_supported(bundle: &str) -> bool {
    bundle == TERMINAL || bundle == ITERM2
}

/// Pure ordering: non-empty AX text wins; the script only runs otherwise.
pub(crate) fn pick_text(ax: Option<String>, script: impl FnOnce() -> Option<String>) -> Option<String> {
    match ax {
        Some(t) if !t.is_empty() => Some(t),
        _ => script(),
    }
}

/// Depth-first search from `root` (pre-order, children in order) for the first
/// node matching `is_target`, visiting at most `limit` nodes and stopping as
/// soon as `expired()` is true (checked before every node).
fn find_first<T>(
    root: T,
    limit: usize,
    expired: impl Fn() -> bool,
    is_target: impl Fn(&T) -> bool,
    children: impl Fn(&T) -> Vec<T>,
) -> Option<T> {
    let mut stack = vec![root];
    let mut seen = 0;
    while let Some(node) = stack.pop() {
        seen += 1;
        if seen > limit || expired() {
            return None;
        }
        if is_target(&node) {
            return Some(node);
        }
        let mut kids = children(&node);
        kids.reverse();
        stack.extend(kids);
    }
    None
}

/// First item of `items` for which `matches` holds, stopping once `expired()`
/// (checked before each item).
fn find_window<T>(items: Vec<T>, expired: impl Fn() -> bool, matches: impl Fn(&T) -> bool) -> Option<T> {
    items.into_iter().take_while(|_| !expired()).find(|w| matches(w))
}

/// `AXValue` of the first `AXTextArea` under the window `window_id` of `pid`
/// (0 = the app's focused window).
///
/// One `AX_DEADLINE` clock covers the whole read and is checked before each
/// window, each node and the final value read. A call already in flight is not
/// interrupted, so the true worst case is the deadline plus about one 0.5 s AX
/// messaging timeout per pending call (roughly 2 s).
fn ax_text(pid: u32, window_id: u32) -> Option<String> {
    let start = Instant::now();
    let expired = || start.elapsed() >= AX_DEADLINE;
    let app = ax::app_element(pid as i32);
    let win = if window_id == 0 {
        ax::focused_window(&app)?
    } else {
        find_window(ax::windows(&app), expired, |w| ax::window_id(w) == Some(window_id))?
    };
    let area = find_first(
        win,
        MAX_NODES,
        expired,
        |n| ax::string_attr(n, "AXRole").as_deref() == Some("AXTextArea"),
        ax::children,
    )?;
    if expired() {
        return None;
    }
    ax::string_attr(&area, "AXValue")
}

fn script_for(bundle: &str) -> Option<&'static str> {
    match bundle {
        TERMINAL => Some(r#"tell application "Terminal" to get contents of selected tab of front window"#),
        ITERM2 => Some(r#"tell application "iTerm2" to get contents of current session of current window"#),
        _ => None,
    }
}

/// Runs `osascript -e script`, killing it after `timeout`. None on any failure.
fn run_script(script: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new("osascript")
        .args(["-e", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Drain stdout on a thread so a large buffer cannot stall the child.
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let buf = rx.recv_timeout(Duration::from_millis(200)).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Where a read got its text from (for the live probe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Ax,
    Script,
    None,
}

/// Reads the last `max_lines` lines of the terminal window `h` (window id 0 =
/// that app's focused window). `allow_script` enables the AppleScript fallback.
pub(crate) fn read_terminal(h: WindowHandle, max_lines: usize, allow_script: bool) -> (Option<String>, Source) {
    if h.0 == 0 {
        return (None, Source::None);
    }
    let pid = h.pid();
    let Some(bundle) = focus::bundle_id(pid).filter(|b| is_supported(b)) else {
        return (None, Source::None);
    };
    let ax = ax_text(pid, h.window_id()).map(|t| t.trim_end().to_string());
    let from_ax = ax.as_deref().is_some_and(|t| !t.is_empty());
    let mut used_script = false;
    let text = pick_text(ax, || {
        used_script = true;
        if !allow_script {
            return None;
        }
        run_script(script_for(&bundle)?, SCRIPT_TIMEOUT).map(|t| t.trim_end().to_string())
    });
    let Some(text) = text else {
        return (None, Source::None);
    };
    let out = last_lines(&text, max_lines);
    if out.is_empty() {
        return (None, Source::None);
    }
    (Some(out), if from_ax && !used_script { Source::Ax } else { Source::Script })
}

pub struct MacTerminalReader;

impl TerminalReader for MacTerminalReader {
    fn foreground_terminal_text(&self, max_lines: usize) -> Option<String> {
        let pid = focus::frontmost_pid()?;
        read_terminal(WindowHandle::mac(pid, 0), max_lines, true).0
    }

    fn terminal_text_of(&self, h: WindowHandle, max_lines: usize) -> Option<String> {
        read_terminal(h, max_lines, true).0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ax_text_wins_over_script() {
        let got = pick_text(Some("ax".into()), || panic!("script must not run"));
        assert_eq!(got.as_deref(), Some("ax"));
    }

    #[test]
    fn empty_ax_falls_back_to_script() {
        assert_eq!(pick_text(Some(String::new()), || Some("s".into())).as_deref(), Some("s"));
        assert_eq!(pick_text(None, || Some("s".into())).as_deref(), Some("s"));
        assert_eq!(pick_text(None, || None), None);
    }

    #[test]
    fn unsupported_bundle_is_none() {
        assert!(is_supported("com.apple.Terminal"));
        assert!(is_supported("com.googlecode.iterm2"));
        assert!(!is_supported("com.apple.TextEdit"));
        assert!(!is_supported("dev.warp.Warp-Stable"));
    }

    #[test]
    fn dfs_is_preorder_and_bounded() {
        // Tree: 1 -> [2 -> [4], 3]; target is 4 (found before 3), then a node cap.
        let kids = |n: &u32| match n {
            1 => vec![2, 3],
            2 => vec![4],
            _ => vec![],
        };
        let visited = std::cell::RefCell::new(Vec::new());
        let found = find_first(1u32, 2000, || false, |n| { visited.borrow_mut().push(*n); *n == 4 }, kids);
        assert_eq!(found, Some(4));
        assert_eq!(*visited.borrow(), vec![1, 2, 4]);
        assert_eq!(find_first(1u32, 2, || false, |n| *n == 4, kids), None);
    }

    #[test]
    fn window_search_stops_at_deadline() {
        let calls = std::cell::Cell::new(0);
        let got = find_window(vec![1, 2, 3, 4], || calls.get() >= 2, |_| {
            calls.set(calls.get() + 1);
            false
        });
        assert_eq!(got, None);
        assert_eq!(calls.get(), 2);
        assert_eq!(find_window(vec![1, 2, 3], || false, |w| *w == 2), Some(2));
    }

    #[test]
    fn ax_search_stops_at_deadline() {
        // Every node visit advances a fake clock by 1 s; the deadline is 3 s.
        let clock = std::cell::Cell::new(0u32);
        let visits = std::cell::Cell::new(0u32);
        let kids = |_: &u32| vec![0u32, 0];
        let found = find_first(
            0u32,
            2000,
            || clock.get() >= 3,
            |_| {
                visits.set(visits.get() + 1);
                clock.set(clock.get() + 1);
                false
            },
            kids,
        );
        assert_eq!(found, None);
        assert_eq!(visits.get(), 3);
    }

    /// Live: reads the Terminal.app window of the pid in `VPROMPT_TERMINAL_PID` through
    /// the real AX API (needs Accessibility, so only the signed app can pass; the
    /// `--probe-terminal` flag is the real check). Prints only the char count.
    #[test]
    #[ignore]
    fn terminal_text_of_foreground() {
        let pid: u32 = std::env::var("VPROMPT_TERMINAL_PID").expect("pid").parse().expect("pid");
        let text = MacTerminalReader.terminal_text_of(WindowHandle::mac(pid, 0), 20).expect("terminal text");
        println!("chars={}", text.chars().count());
        assert!(text.contains("vprompt-terminal-probe"));
    }
}
