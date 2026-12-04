//! macOS implementations. This is the skeleton: every reader returns "not
//! available" and nothing ever sends input or changes system state. Later
//! tasks replace the stubs with real implementations.

pub mod anchor;
pub mod autostart;
pub mod ax;
pub mod chat_ax;
pub mod clipboard;
pub mod clipboard_store;
pub mod credentials;
pub mod dialog;
pub mod focus;
pub mod keylabel;
pub mod keys;
pub mod metal;
pub mod permissions;
#[cfg(debug_assertions)]
pub mod probe;
#[cfg(test)]
mod smoke;
pub mod terminal_ax;
pub mod text_field;
pub mod ui_lang;
pub mod watchdog;
pub mod window;

use super::{Platform, WindowHandle};

/// Clipboard text of the live paste probes (debug `--probe-paste`, smoke test).
#[cfg(any(test, debug_assertions))]
pub(crate) const PASTE_PROBE_TEXT: &str = "vPrompt paste probe 粘贴测试";

/// True when `h` belongs to this process: the handle's low 32 bits carry the
/// owning pid. Handle 0 is "no window".
pub fn is_own_handle(h: WindowHandle) -> bool {
    h.0 != 0 && (h.0 as u64 & 0xFFFF_FFFF) as u32 == std::process::id()
}

/// Construct all macOS implementations in one place. The recorder is created
/// separately (`platform::audio::CpalRecorder::new`) because it is not `Send`.
pub fn default_platform() -> Platform {
    Platform {
        clipboard: Box::new(clipboard::MacClipboard),
        focus: Box::new(focus::MacFocus),
        focus_for_selection: Box::new(focus::MacFocus),
        credentials: Box::new(credentials::MacCredentials::default()),
        terminal: Box::new(terminal_ax::MacTerminalReader),
        chat: Box::new(chat_ax::MacChatReader),
        clipboard_store: Box::new(clipboard_store::MacClipboardStore),
        keys: Box::new(keys::MacKeys),
        anchor: Box::new(anchor::MacAnchor),
        field: Box::new(text_field::MacTextField),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::PasteOutcome;

    #[test]
    fn own_handle_is_matched_by_pid() {
        let pid = std::process::id() as isize;
        assert!(is_own_handle(WindowHandle(pid)));
        assert!(is_own_handle(WindowHandle((7 << 32) | pid)));
        assert!(!is_own_handle(WindowHandle(0)));
        assert!(!is_own_handle(WindowHandle(pid + 1)));
    }

    #[test]
    fn stubs_are_inert() {
        let p = default_platform();
        // Focus is real since Task 7 (see focus.rs tests); only the zero handle is inert.
        assert_eq!(p.focus.window_info(WindowHandle(0)), None);
        assert_eq!(p.focus.paste_into(WindowHandle(42)), PasteOutcome::NotForeground);
        // The foreground reader depends on the real frontmost app, so only the handle path is checked.
        assert_eq!(p.terminal.terminal_text_of(WindowHandle(42), 20), None);
        assert!(p.chat.read_chat(WindowHandle(42)).is_none());
        // Credentials are real since Task 10 (see credentials.rs live test); never
        // touched here so the user's real Keychain item stays untouched.
        assert_eq!(autostart::entry("vPrompt-no-such-entry"), (None, false));
    }
}
