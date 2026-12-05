//! The focused text field of the frontmost app, through the Accessibility API:
//! read its text and selection, select a range, delete a range. Offsets are
//! UTF-16 code units, as AX `CFRange`s count them.
//!
//! Every call checks the live element first: its app is the frontmost one, it
//! belongs to that app (and to the target window when that is known), it is
//! not a password field and its value can be set. Apps whose fields cannot be
//! read give None: nothing is inserted there and the overlay offers both
//! versions instead.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::focus::{self, cg};
use super::{ax, permissions};
use crate::insert::{MAX_FIELD_CHARS, readable};
use crate::platform::{FieldText, TextField, WindowHandle};

/// kVK_Delete (the Backspace key).
const KEY_DELETE: u16 = 0x33;
/// How long a change made through AX or a key may take to show in the field.
const SETTLE: Duration = Duration::from_millis(300);
const POLL: Duration = Duration::from_millis(15);
/// How long a Chromium app may take to build its accessibility tree once asked.
const WEB_AX_WAIT: Duration = Duration::from_millis(500);

/// Chromium browsers build the accessibility tree of a page only for assistive
/// apps that set `AXEnhancedUserInterface`; Electron apps answer
/// `AXManualAccessibility` instead (set for every app; the others ignore it).
const CHROMIUM_BROWSERS: &[&str] = &[
    "com.google.Chrome", "com.google.Chrome.beta", "com.google.Chrome.dev", "com.google.Chrome.canary",
    "com.microsoft.edgemac", "com.brave.Browser", "company.thebrowser.Browser", "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera", "org.chromium.Chromium",
];

/// Whether a focused element may be read and typed into: it belongs to `pid`,
/// which is the frontmost app, it is not a password field and it is editable.
pub(crate) fn usable(pid: u32, front: Option<u32>, owner: Option<u32>, subrole: Option<&str>, editable: bool) -> bool {
    pid != 0 && front == Some(pid) && owner == Some(pid) && subrole != Some("AXSecureTextField") && editable
}

/// The element is in the window the handle names (0: any window). An element
/// whose window cannot be read is not rejected for it.
pub(crate) fn same_window(want: u32, got: Option<u32>) -> bool {
    want == 0 || got.is_none_or(|g| g == want)
}

/// `AXNumberOfCharacters` counts UTF-16 units, at most two per character: a
/// count over twice the limit is too long to read without fetching the text.
pub(crate) fn too_long_by_count(units: i64) -> bool {
    units > 2 * MAX_FIELD_CHARS as i64
}

/// `text` without the UTF-16 range [start, end); None when the range is out of
/// bounds or splits a character.
pub(crate) fn without_range(text: &str, start: usize, end: usize) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if start > end || end > units.len() {
        return None;
    }
    let head = String::from_utf16(&units[..start]).ok()?;
    let tail = String::from_utf16(&units[end..]).ok()?;
    Some(head + &tail)
}

/// Asks a Chromium-based app for its accessibility tree, once per process.
/// True when it was switched on just now (the tree is then built in the
/// background).
fn enable_web_ax(pid: u32) -> bool {
    static ASKED: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
    if !ASKED.lock().unwrap_or_else(|e| e.into_inner()).insert(pid) {
        return false;
    }
    let app = ax::app_element(pid as i32);
    let electron = ax::set_bool_attr(&app, "AXManualAccessibility", true);
    let chromium = focus::bundle_id(pid).is_some_and(|b| CHROMIUM_BROWSERS.contains(&b.as_str()))
        && ax::set_bool_attr(&app, "AXEnhancedUserInterface", true);
    electron || chromium
}

/// The element that has keyboard focus, for app `pid`: the system-wide focus
/// (the caller checks that it is in `pid`; a Spotlight-like panel of another
/// app fails that). The app's own focused element instead when our overlay
/// holds the keyboard focus (the user's app is still the frontmost one), or
/// when the system-wide query fails (kAXErrorCannotComplete in processes
/// without a window-server connection, such as tests).
pub(crate) fn focused_of(pid: u32) -> Option<ax::AxElement> {
    match ax::system_focused_element() {
        Some(el) if ax::pid_of(&el) != Some(std::process::id()) => Some(el),
        _ => ax::focused_element(&ax::app_element(pid as i32)),
    }
}

/// Password fields never count, whatever else they offer.
pub(crate) fn is_password(el: &ax::AxElement) -> bool {
    ax::string_attr(el, "AXSubrole").as_deref() == Some("AXSecureTextField")
}

/// The focused field of the window `h`, when it may be read and typed into.
fn field_of(h: WindowHandle) -> Option<ax::AxElement> {
    let pid = h.pid();
    if h.0 == 0 || !permissions::accessibility_trusted() || focus::frontmost_pid() != Some(pid) {
        return None;
    }
    let check = || {
        let el = focused_of(pid)?;
        let subrole = ax::string_attr(&el, "AXSubrole");
        let ok = usable(pid, focus::frontmost_pid(), ax::pid_of(&el), subrole.as_deref(), ax::is_settable(&el, "AXValue"))
            && same_window(h.window_id(), ax::element_attr(&el, "AXWindow").and_then(|w| ax::window_id(&w)));
        ok.then_some(el)
    };
    if enable_web_ax(pid) {
        // Chromium builds the tree in the background: give it a moment, once.
        let t = Instant::now();
        loop {
            if let Some(el) = check() {
                return Some(el);
            }
            if t.elapsed() >= WEB_AX_WAIT {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    check()
}

fn read_value(el: &ax::AxElement) -> Option<FieldText> {
    if ax::int_attr(el, "AXNumberOfCharacters").is_some_and(too_long_by_count) {
        return None;
    }
    let text = ax::string_attr(el, "AXValue")?;
    readable(&text).then_some(FieldText { text })
}

/// Polls `f` every `POLL` until it gives Some or `max` has passed.
fn poll<T>(max: Duration, f: impl Fn() -> Option<T>) -> Option<T> {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if t.elapsed() >= max {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

/// Selects [start, end) and reads the selection back: false unless AX holds
/// exactly that range afterwards.
fn select_in(el: &ax::AxElement, start: usize, end: usize) -> bool {
    let Some(len) = end.checked_sub(start) else { return false };
    if !ax::set_range_attr(el, "AXSelectedTextRange", (start, len)) {
        return false;
    }
    poll(SETTLE, || (ax::range_attr(el, "AXSelectedTextRange") == Some((start, len))).then_some(())).is_some()
}

/// The field's text once it differs from `old`; None when it stays the same
/// (or cannot be read) for `SETTLE`.
fn changed_text(el: &ax::AxElement, old: &str) -> Option<String> {
    poll(SETTLE, || read_value(el).map(|f| f.text).filter(|t| t != old))
}

/// The caret / selection of app `pid`'s focused element, without the field
/// checks (only to see that a paste has landed).
pub(crate) fn selection_of(pid: u32) -> Option<(usize, usize)> {
    focused_of(pid).filter(|el| ax::pid_of(el) == Some(pid)).and_then(|el| ax::range_attr(&el, "AXSelectedTextRange"))
}

pub struct MacTextField;

impl TextField for MacTextField {
    fn read(&self, h: WindowHandle) -> Option<FieldText> {
        read_value(&field_of(h)?)
    }

    fn selection(&self, h: WindowHandle) -> Option<(usize, usize)> {
        let (start, len) = ax::range_attr(&field_of(h)?, "AXSelectedTextRange")?;
        Some((start, start + len))
    }

    fn select(&self, h: WindowHandle, start: usize, end: usize) -> bool {
        field_of(h).is_some_and(|el| select_in(&el, start, end))
    }

    /// Selects the range and empties it through AX (`AXSelectedText`), which
    /// sends no key: the user may still hold the hotkey's modifiers, and a
    /// Delete key with them is another command (⌘⌫ deletes a whole note in
    /// some apps). Only an app that ignores the AX edit gets a plain Delete
    /// key, once no modifier is down. Either way the field must read exactly
    /// the old text without the range afterwards.
    fn delete_range(&self, h: WindowHandle, start: usize, end: usize) -> bool {
        let Some(el) = field_of(h) else { return false };
        let Some(before) = read_value(&el) else { return false };
        let Some(expected) = without_range(&before.text, start, end) else { return false };
        if !select_in(&el, start, end) {
            return false;
        }
        if ax::set_string_attr(&el, "AXSelectedText", "") {
            match changed_text(&el, &before.text) {
                Some(t) => return t == expected,
                None => crate::logging::info("delete: the AX edit changed nothing; trying the Delete key"),
            }
        }
        if !focus::ready_for_keys(h.pid()) || !cg::post_keys(&[(KEY_DELETE, true, 0), (KEY_DELETE, false, 0)]) {
            return false;
        }
        changed_text(&el, &before.text).is_some_and(|t| t == expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_frontmost_apps_own_editable_non_password_field_is_usable() {
        assert!(usable(7, Some(7), Some(7), Some("AXStandardWindow"), true));
        assert!(usable(7, Some(7), Some(7), None, true));
        // Another app in front, or the focus in another app (an open Spotlight panel).
        assert!(!usable(7, Some(8), Some(7), None, true));
        assert!(!usable(7, None, Some(7), None, true));
        assert!(!usable(7, Some(7), Some(8), None, true));
        assert!(!usable(7, Some(7), None, None, true));
        // Password field, read-only text.
        assert!(!usable(7, Some(7), Some(7), Some("AXSecureTextField"), true));
        assert!(!usable(7, Some(7), Some(7), None, false));
        // No app.
        assert!(!usable(0, Some(0), Some(0), None, true));
    }

    #[test]
    fn the_field_must_be_in_the_target_window_when_both_are_known() {
        assert!(same_window(0, Some(5)));
        assert!(same_window(5, Some(5)));
        assert!(same_window(5, None));
        assert!(!same_window(5, Some(6)));
    }

    #[test]
    fn a_count_over_twice_the_limit_is_too_long_without_reading() {
        let max = MAX_FIELD_CHARS as i64;
        assert!(!too_long_by_count(0));
        // Up to two UTF-16 units per character: this may still be readable.
        assert!(!too_long_by_count(2 * max));
        assert!(too_long_by_count(2 * max + 1));
    }

    /// Live: brings TextEdit's own probe document (a window titled
    /// `vprompt-field-probe…`, opened beforehand) to the front, then prints what
    /// the anchor and the field calls see, selects its first word and deletes
    /// it. Touches no other window.
    /// cargo test -p vprompt --lib live_field_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_field_probe() {
        use crate::platform::{Focus, InputAnchor};
        let pid = focus::pid_of_bundle("com.apple.TextEdit").expect("TextEdit is running");
        focus::MacFocus.restore(WindowHandle::mac(pid, 0));
        std::thread::sleep(Duration::from_millis(800));
        let app = ax::app_element(pid as i32);
        let title = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle")).unwrap_or_default();
        assert!(title.starts_with("vprompt-field-probe"), "front TextEdit window is {title:?}");
        let h = focus::MacFocus.foreground();
        assert_eq!(h.pid(), pid, "TextEdit is in front");
        let f = MacTextField;
        let el = focused_of(pid).expect("focused element");
        println!("owner={:?} role={:?} subrole={:?} settable={} chars={:?} frame={:?}",
            ax::pid_of(&el), ax::string_attr(&el, "AXRole"), ax::string_attr(&el, "AXSubrole"),
            ax::is_settable(&el, "AXValue"), ax::int_attr(&el, "AXNumberOfCharacters"), ax::frame(&el));
        // A known text: line 1 is [0, 29), "\n" at 29, line 2 is [30, 45), "\n" at 45.
        assert!(ax::set_string_attr(&el, "AXValue", "Hello vPrompt probe line one.\n第二行：中文内容，用来测光标。\n"));
        println!("read={:?}", f.read(h).map(|t| t.text));
        for p in [0usize, 6, 29, 30, 35, 45, 46] {
            assert!(f.select(h, p, p), "caret to {p}");
            print!("caret {p}:");
            for (range, what) in [((p, 0), "empty"), ((p, 1), "after"), ((p.wrapping_sub(1), 1), "before")] {
                if range.0 == usize::MAX {
                    continue;
                }
                print!(" {what}={:?}{:?}", ax::bounds_for_range(&el, range), ax::string_for_range(&el, range));
            }
            println!(" -> anchor={:?}", super::super::anchor::MacAnchor.anchor());
        }
        println!("select(0,5)={} selection={:?}", f.select(h, 0, 5), f.selection(h));
        println!("delete_range(0,5)={} read={:?}", f.delete_range(h, 0, 5), f.read(h).map(|t| t.text));
        println!("selection after delete={:?} anchor={:?}", f.selection(h), super::super::anchor::MacAnchor.anchor());
    }

    /// Live, AX only (no key events): Safari in front showing the local page
    /// `vprompt-web-probe.html` with one of its fields focused. Prints what the
    /// anchor and the field calls see, selects the first three characters and
    /// empties them through `AXSelectedText` (what `delete_range` tries first).
    /// cargo test -p vprompt --lib live_web_field_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_web_field_probe() {
        use crate::platform::{Focus, InputAnchor};
        let pid = focus::pid_of_bundle("com.apple.Safari").expect("Safari is running");
        focus::MacFocus.restore(WindowHandle::mac(pid, 0));
        std::thread::sleep(Duration::from_millis(800));
        let app = ax::app_element(pid as i32);
        let title = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle")).unwrap_or_default();
        assert!(title.starts_with("vprompt-web-probe"), "front Safari window is {title:?}");
        let h = focus::MacFocus.foreground();
        let f = MacTextField;
        let el = focused_of(pid).expect("focused element");
        println!("role={:?} subrole={:?} settable={} chars={:?} frame={:?}",
            ax::string_attr(&el, "AXRole"), ax::string_attr(&el, "AXSubrole"),
            ax::is_settable(&el, "AXValue"), ax::int_attr(&el, "AXNumberOfCharacters"), ax::frame(&el));
        println!("read={:?} selection={:?} anchor={:?}", f.read(h).map(|t| t.text), f.selection(h), super::super::anchor::MacAnchor.anchor());
        if f.read(h).is_none() {
            return;
        }
        println!("select(0,3)={} selection={:?}", f.select(h, 0, 3), f.selection(h));
        let before = f.read(h).map(|t| t.text).unwrap_or_default();
        let set = ax::set_string_attr(&el, "AXSelectedText", "");
        println!("AXSelectedText=\"\" accepted={set} changed_to={:?}", changed_text(&el, &before));
        println!("selection after={:?} anchor after={:?}", f.selection(h), super::super::anchor::MacAnchor.anchor());
    }

    /// Live, AX only: Safari showing the probe page with its password input
    /// focused (`vprompt-web-probe.html#password`). Nothing may read, select or
    /// anchor to it, so insert-first never types there.
    /// cargo test -p vprompt --lib live_password_field_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_password_field_probe() {
        use crate::platform::{Focus, InputAnchor};
        let pid = focus::pid_of_bundle("com.apple.Safari").expect("Safari is running");
        focus::MacFocus.restore(WindowHandle::mac(pid, 0));
        std::thread::sleep(Duration::from_millis(800));
        let app = ax::app_element(pid as i32);
        let title = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle")).unwrap_or_default();
        assert!(title.starts_with("vprompt-web-probe"), "front Safari window is {title:?}");
        let el = focused_of(pid).expect("focused element");
        println!("role={:?} subrole={:?}", ax::string_attr(&el, "AXRole"), ax::string_attr(&el, "AXSubrole"));
        assert!(is_password(&el), "the focused element is not the password input");
        let h = focus::MacFocus.foreground();
        let f = MacTextField;
        assert!(f.read(h).is_none());
        assert!(f.selection(h).is_none());
        assert!(!f.select(h, 0, 1));
        assert!(super::super::anchor::MacAnchor.anchor().is_none());
    }

    #[test]
    fn removing_a_range_counts_utf16_units() {
        assert_eq!(without_range("Hello world", 5, 11).as_deref(), Some("Hello"));
        assert_eq!(without_range("你好，世界", 2, 5).as_deref(), Some("你好"));
        // 😀 is two UTF-16 units.
        assert_eq!(without_range("a😀b", 1, 3).as_deref(), Some("ab"));
        assert_eq!(without_range("abc", 1, 1).as_deref(), Some("abc"));
        // Out of bounds, reversed, or through the middle of a character.
        assert_eq!(without_range("abc", 2, 4), None);
        assert_eq!(without_range("abc", 2, 1), None);
        assert_eq!(without_range("a😀b", 1, 2), None);
    }
}
