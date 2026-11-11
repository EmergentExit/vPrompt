//! Reply assistant fallback: the current text selection of the foreground
//! window, copied with a synthetic Ctrl+C. The user's clipboard is put back
//! afterwards, and is never touched when there was no selection.

use std::time::{Duration, Instant};

use crate::platform::{ClipboardStore, Keys};

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Longest wait for the hotkey's modifiers to be released.
    pub modifiers: Duration,
    /// Longest wait for the app to put the selection on the clipboard.
    pub copy: Duration,
    /// Poll interval, and the settle time after the first change.
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { modifiers: Duration::from_millis(1500), copy: Duration::from_millis(500), poll: Duration::from_millis(15) }
    }
}

/// The selected text, or None (no selection, clipboard unreadable, empty copy).
pub fn copy_selection(clip: &dyn ClipboardStore, keys: &dyn Keys, t: Timing) -> Option<String> {
    keys.release_modifiers(t.modifiers);
    let before = clip.sequence();
    // Never overwrite a clipboard that cannot be put back.
    let snap = clip.snapshot().ok()?;
    keys.send_copy();
    let deadline = Instant::now() + t.copy;
    while clip.sequence() == before {
        if Instant::now() >= deadline {
            // No selection: the app did not copy anything; the clipboard is untouched.
            return None;
        }
        std::thread::sleep(t.poll);
    }
    // Apps may write several formats one after another: let them finish.
    std::thread::sleep(t.poll * 3);
    let text = clip.text();
    if let Err(e) = clip.restore(&snap) {
        crate::logging::warn(&format!("reply: clipboard restore failed: {e}"));
    }
    let text = text?.replace("\r\n", "\n").trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The real selection source: OS clipboard + synthetic keys.
pub struct PlatformSelection {
    pub clip: Box<dyn ClipboardStore + Send + Sync>,
    pub keys: Box<dyn Keys + Send + Sync>,
}

impl crate::flow::SelectionSource for PlatformSelection {
    fn copy_selection(&self) -> Option<String> {
        copy_selection(self.clip.as_ref(), self.keys.as_ref(), Timing::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{ClipboardSnapshot, PlatformError};
    use std::sync::Mutex;

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;

    fn text_fmt(s: &str) -> (u32, Vec<u8>) {
        (CF_UNICODETEXT, s.as_bytes().to_vec())
    }

    /// In-memory clipboard; `copy_gives` is what the app's Ctrl+C puts there.
    #[derive(Default)]
    struct World {
        board: Mutex<ClipboardSnapshot>,
        seq: Mutex<u32>,
        copy_gives: Option<String>,
        snapshot_fails: bool,
        log: Mutex<Vec<String>>,
    }
    impl World {
        fn with(board: Vec<(u32, Vec<u8>)>, copy_gives: Option<&str>) -> Self {
            Self {
                board: Mutex::new(ClipboardSnapshot { formats: board }),
                copy_gives: copy_gives.map(str::to_string),
                ..Default::default()
            }
        }
        fn log(&self, s: &str) {
            self.log.lock().unwrap().push(s.to_string());
        }
    }
    impl ClipboardStore for World {
        fn sequence(&self) -> u32 {
            *self.seq.lock().unwrap()
        }
        fn snapshot(&self) -> crate::platform::Result<ClipboardSnapshot> {
            self.log("snapshot");
            if self.snapshot_fails {
                return Err(PlatformError("locked".into()));
            }
            Ok(self.board.lock().unwrap().clone())
        }
        fn restore(&self, s: &ClipboardSnapshot) -> crate::platform::Result<()> {
            self.log("restore");
            *self.board.lock().unwrap() = s.clone();
            *self.seq.lock().unwrap() += 1;
            Ok(())
        }
        fn text(&self) -> Option<String> {
            self.board
                .lock()
                .unwrap()
                .formats
                .iter()
                .find(|(f, _)| *f == CF_UNICODETEXT)
                .map(|(_, b)| String::from_utf8(b.clone()).unwrap())
        }
    }
    impl Keys for World {
        fn release_modifiers(&self, _max: Duration) {
            self.log("modifiers");
        }
        fn send_copy(&self) {
            self.log("ctrl+c");
            if let Some(t) = &self.copy_gives {
                *self.board.lock().unwrap() = ClipboardSnapshot { formats: vec![text_fmt(t)] };
                *self.seq.lock().unwrap() += 1;
            }
        }
    }

    fn fast() -> Timing {
        Timing { modifiers: Duration::from_millis(10), copy: Duration::from_millis(60), poll: Duration::from_millis(2) }
    }

    #[test]
    fn selection_is_returned_and_the_clipboard_restored() {
        let original = vec![text_fmt("user's own clipboard"), (CF_DIB, vec![1, 2, 3, 4])];
        let w = World::with(original.clone(), Some("  Can you join the 3pm call?\r\n"));
        let got = copy_selection(&w, &w, fast());
        assert_eq!(got.as_deref(), Some("Can you join the 3pm call?"));
        assert_eq!(w.board.lock().unwrap().formats, original, "every format is back");
        assert_eq!(*w.log.lock().unwrap(), vec!["modifiers", "snapshot", "ctrl+c", "restore"]);
    }

    #[test]
    fn no_selection_leaves_the_clipboard_alone() {
        let original = vec![text_fmt("keep me")];
        let w = World::with(original.clone(), None);
        assert_eq!(copy_selection(&w, &w, fast()), None);
        assert_eq!(w.board.lock().unwrap().formats, original);
        assert!(!w.log.lock().unwrap().contains(&"restore".to_string()), "nothing to restore");
    }

    #[test]
    fn an_empty_clipboard_is_emptied_again() {
        let w = World::with(vec![], Some("selected"));
        assert_eq!(copy_selection(&w, &w, fast()).as_deref(), Some("selected"));
        assert!(w.board.lock().unwrap().formats.is_empty());
    }

    #[test]
    fn whitespace_selection_is_none_but_restored() {
        let original = vec![text_fmt("x")];
        let w = World::with(original.clone(), Some(" \n "));
        assert_eq!(copy_selection(&w, &w, fast()), None);
        assert_eq!(w.board.lock().unwrap().formats, original);
    }

    #[test]
    fn unreadable_clipboard_means_no_ctrl_c() {
        let mut w = World::with(vec![text_fmt("x")], Some("sel"));
        w.snapshot_fails = true;
        assert_eq!(copy_selection(&w, &w, fast()), None);
        assert!(!w.log.lock().unwrap().contains(&"ctrl+c".to_string()), "never overwrite what cannot be restored");
        assert_eq!(w.board.lock().unwrap().formats, vec![text_fmt("x")]);
    }
}
