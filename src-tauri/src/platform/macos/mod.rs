//! macOS implementations. This is the skeleton: every reader returns "not
//! available" and nothing ever sends input or changes system state. Later
//! tasks replace the stubs with real implementations.

pub mod autostart;
pub mod ax;
pub mod chat_ax;
pub mod clipboard;
pub mod clipboard_store;
pub mod credentials;
pub mod dialog;
pub mod focus;
pub mod keys;
pub mod permissions;
#[cfg(debug_assertions)]
pub mod probe;
#[cfg(test)]
mod smoke;
pub mod terminal_ax;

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
        credentials: Box::new(credentials::MacCredentials),
        terminal: Box::new(terminal_ax::MacTerminalReader),
        chat: Box::new(chat_ax::MacChatReader),
        clipboard_store: Box::new(clipboard_store::MacClipboardStore),
        keys: Box::new(keys::MacKeys),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::PasteOutcome;
    use crate::platform::ClipboardSnapshot;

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
        assert_eq!(p.terminal.foreground_terminal_text(20), None);
        assert_eq!(p.terminal.terminal_text_of(WindowHandle(42), 20), None);
        assert!(p.chat.read_chat(WindowHandle(42)).is_none());
        assert_eq!(p.clipboard_store.sequence(), 0);
        assert!(p.clipboard_store.snapshot().is_err());
        assert!(p.clipboard_store.restore(&ClipboardSnapshot::default()).is_err());
        assert_eq!(p.clipboard_store.text(), None);
        assert_eq!(p.credentials.get(), Ok(None));
        assert!(p.credentials.set("dummy").is_err());
        assert!(p.credentials.delete().is_err());
        assert_eq!(autostart::entry("vPrompt"), (None, false));
    }
}
