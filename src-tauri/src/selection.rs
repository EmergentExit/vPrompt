//! Reply assistant fallback: the current text selection of the foreground
//! window, copied with a synthetic Ctrl+C. The user's clipboard is put back
//! afterwards, and is never touched when there was no selection.

use std::time::{Duration, Instant};

use crate::platform::{ClipboardStore, Focus, Keys, WindowHandle};

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Longest wait for the hotkey's modifiers to be released.
    pub modifiers: Duration,
    /// Wait for the app to put the selection on the clipboard.
    pub copy: Duration,
    /// After `copy`, keep watching this long: a late copy is still restored.
    pub grace: Duration,
    /// Poll interval, and the settle time after the first change.
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            modifiers: Duration::from_millis(1500),
            copy: Duration::from_millis(500),
            grace: Duration::from_millis(1500),
            poll: Duration::from_millis(15),
        }
    }
}

/// The selected text, or None (no selection, clipboard unreadable, empty copy,
/// or the foreground window is no longer the target: `is_target` is checked
/// right before Ctrl+C).
pub fn copy_selection(
    clip: &dyn ClipboardStore,
    keys: &dyn Keys,
    t: Timing,
    is_target: &dyn Fn() -> bool,
) -> Option<String> {
    // One snapshot -> copy -> read -> restore at a time, process-wide: an
    // overlapping run would snapshot the other's copy and "restore" it.
    let _one = COPY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::logging::debug("selection: copying");
    keys.release_modifiers(t.modifiers);
    let before = clip.sequence();
    // Never overwrite a clipboard that cannot be put back.
    let snap = match clip.snapshot() {
        Ok(s) => s,
        Err(e) => {
            crate::logging::debug(&format!("selection: clipboard snapshot failed: {e}"));
            return None;
        }
    };
    if !is_target() {
        crate::logging::debug("selection: target window no longer in front");
        return None;
    }
    keys.send_copy();
    let quick = Instant::now() + t.copy;
    let last = quick + t.grace;
    while clip.sequence() == before {
        // Past `copy` there is most likely no selection, but a slow app may still
        // copy: keep watching through `grace` so a late copy is put back too.
        if Instant::now() >= last {
            crate::logging::debug("selection: nothing was copied");
            return None; // nothing was copied: the clipboard is untouched
        }
        std::thread::sleep(t.poll);
    }
    // Apps may write several formats one after another: let them finish.
    std::thread::sleep(t.poll * 3);
    let text = clip.text();
    if clip.restore(&snap).is_err() {
        std::thread::sleep(t.poll * 3);
        if let Err(e) = clip.restore(&snap) {
            crate::logging::warn(&format!("reply: clipboard restore failed: {e}"));
        }
    }
    crate::logging::debug(&format!("selection: copied, text chars={:?}", text.as_ref().map(|t| t.chars().count())));
    let text = text?.replace("\r\n", "\n").trim().to_string();
    (!text.is_empty()).then_some(text)
}

static COPY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The real selection source: OS clipboard + synthetic keys.
pub struct PlatformSelection {
    pub clip: Box<dyn ClipboardStore + Send + Sync>,
    pub keys: Box<dyn Keys + Send + Sync>,
    pub focus: Box<dyn Focus + Send + Sync>,
}

impl crate::flow::SelectionSource for PlatformSelection {
    fn copy_selection(&self, target: WindowHandle) -> Option<String> {
        let is_target = || self.focus.foreground() == target;
        copy_selection(self.clip.as_ref(), self.keys.as_ref(), Timing::default(), &is_target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{ClipboardSnapshot, PlatformError};
    use std::sync::Arc;
    use std::sync::Mutex;

    use crate::platform::ClipFormat;

    #[cfg(windows)]
    fn text_format() -> ClipFormat {
        13 // CF_UNICODETEXT
    }
    #[cfg(not(windows))]
    fn text_format() -> ClipFormat {
        ClipFormat { item: 0, uti: "public.utf8-plain-text".into() }
    }
    #[cfg(windows)]
    fn image_format() -> ClipFormat {
        8 // CF_DIB
    }
    #[cfg(not(windows))]
    fn image_format() -> ClipFormat {
        ClipFormat { item: 0, uti: "public.png".into() }
    }

    fn text_fmt(s: &str) -> (ClipFormat, Vec<u8>) {
        (text_format(), s.as_bytes().to_vec())
    }

    /// In-memory clipboard; `copy_gives` is what the app's Ctrl+C puts there,
    /// `copy_delay` after the keys (on another thread, like a real app).
    #[derive(Default)]
    struct World {
        board: Mutex<ClipboardSnapshot>,
        seq: Mutex<u32>,
        copy_gives: Option<String>,
        copy_delay: Duration,
        snapshot_fails: bool,
        /// Restores that fail before one succeeds.
        restore_failures: Mutex<u32>,
        log: Mutex<Vec<String>>,
    }
    impl World {
        fn with(board: Vec<(ClipFormat, Vec<u8>)>, copy_gives: Option<&str>) -> Self {
            Self {
                board: Mutex::new(ClipboardSnapshot { formats: board }),
                copy_gives: copy_gives.map(str::to_string),
                ..Default::default()
            }
        }
        fn log(&self, s: &str) {
            self.log.lock().unwrap().push(s.to_string());
        }
        fn put(&self, t: &str) {
            *self.board.lock().unwrap() = ClipboardSnapshot { formats: vec![text_fmt(t)] };
            *self.seq.lock().unwrap() += 1;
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
            let mut f = self.restore_failures.lock().unwrap();
            if *f > 0 {
                *f -= 1;
                return Err(PlatformError("busy".into()));
            }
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
                .find(|(f, _)| *f == text_format())
                .map(|(_, b)| String::from_utf8(b.clone()).unwrap())
        }
    }
    /// Keys for an `Arc<World>` so a late copy can land from another thread.
    struct K(Arc<World>);
    impl Keys for K {
        fn release_modifiers(&self, _max: Duration) {
            self.0.log("modifiers");
        }
        fn send_copy(&self) {
            self.0.log("ctrl+c");
            let Some(t) = self.0.copy_gives.clone() else { return };
            if self.0.copy_delay.is_zero() {
                self.0.put(&t);
            } else {
                let w = self.0.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(w.copy_delay);
                    w.put(&t);
                });
            }
        }
    }

    fn fast() -> Timing {
        Timing {
            modifiers: Duration::from_millis(10),
            copy: Duration::from_millis(60),
            grace: Duration::from_millis(300),
            poll: Duration::from_millis(2),
        }
    }

    fn yes() -> bool {
        true
    }

    fn run(w: &Arc<World>) -> Option<String> {
        copy_selection(w.as_ref(), &K(w.clone()), fast(), &yes)
    }

    #[test]
    fn selection_is_returned_and_the_clipboard_restored() {
        let original = vec![text_fmt("user's own clipboard"), (image_format(), vec![1, 2, 3, 4])];
        let w = Arc::new(World::with(original.clone(), Some("  Can you join the 3pm call?\r\n")));
        assert_eq!(run(&w).as_deref(), Some("Can you join the 3pm call?"));
        assert_eq!(w.board.lock().unwrap().formats, original, "every format is back");
        assert_eq!(*w.log.lock().unwrap(), vec!["modifiers", "snapshot", "ctrl+c", "restore"]);
    }

    #[test]
    fn no_selection_leaves_the_clipboard_alone() {
        let original = vec![text_fmt("keep me")];
        let w = Arc::new(World::with(original.clone(), None));
        assert_eq!(run(&w), None);
        assert_eq!(w.board.lock().unwrap().formats, original);
        assert!(!w.log.lock().unwrap().contains(&"restore".to_string()), "nothing to restore");
    }

    #[test]
    fn an_empty_clipboard_is_emptied_again() {
        let w = Arc::new(World::with(vec![], Some("selected")));
        assert_eq!(run(&w).as_deref(), Some("selected"));
        assert!(w.board.lock().unwrap().formats.is_empty());
    }

    #[test]
    fn whitespace_selection_is_none_but_restored() {
        let original = vec![text_fmt("x")];
        let w = Arc::new(World::with(original.clone(), Some(" \n ")));
        assert_eq!(run(&w), None);
        assert_eq!(w.board.lock().unwrap().formats, original);
    }

    #[test]
    fn unreadable_clipboard_means_no_ctrl_c() {
        let mut w = World::with(vec![text_fmt("x")], Some("sel"));
        w.snapshot_fails = true;
        let w = Arc::new(w);
        assert_eq!(run(&w), None);
        assert!(!w.log.lock().unwrap().contains(&"ctrl+c".to_string()), "never overwrite what cannot be restored");
        assert_eq!(w.board.lock().unwrap().formats, vec![text_fmt("x")]);
    }

    #[test]
    fn a_late_copy_is_still_restored() {
        // The app copies after the 60 ms wait but within the grace period.
        let original = vec![text_fmt("user's clipboard")];
        let mut w = World::with(original.clone(), Some("slow selection"));
        w.copy_delay = Duration::from_millis(150);
        let w = Arc::new(w);
        let got = run(&w);
        assert_eq!(w.board.lock().unwrap().formats, original, "the late copy must not stay on the clipboard");
        assert_eq!(got.as_deref(), Some("slow selection"));
    }

    #[test]
    fn no_ctrl_c_when_the_target_is_no_longer_in_front() {
        let original = vec![text_fmt("x")];
        let w = Arc::new(World::with(original.clone(), Some("sel")));
        let no = || false;
        assert_eq!(copy_selection(w.as_ref(), &K(w.clone()), fast(), &no), None);
        assert!(!w.log.lock().unwrap().contains(&"ctrl+c".to_string()));
        assert_eq!(w.board.lock().unwrap().formats, original);
    }

    #[test]
    fn a_failed_restore_is_retried() {
        let original = vec![text_fmt("user's clipboard")];
        let w = World::with(original.clone(), Some("sel"));
        *w.restore_failures.lock().unwrap() = 1;
        let w = Arc::new(w);
        assert_eq!(run(&w).as_deref(), Some("sel"));
        assert_eq!(w.board.lock().unwrap().formats, original);
    }

    #[test]
    fn overlapping_copies_never_leave_the_selection_on_the_clipboard() {
        // Two presses in quick succession: without serialization the second run
        // snapshots the first run's copy and "restores" it at the end.
        let original = vec![text_fmt("user's clipboard")];
        let mut w = World::with(original.clone(), Some("selection"));
        w.copy_delay = Duration::from_millis(20);
        let w = Arc::new(w);
        let t = Timing { poll: Duration::from_millis(20), ..fast() };
        std::thread::scope(|s| {
            let a = s.spawn(|| copy_selection(w.as_ref(), &K(w.clone()), t, &yes));
            std::thread::sleep(Duration::from_millis(50));
            let b = s.spawn(|| copy_selection(w.as_ref(), &K(w.clone()), t, &yes));
            a.join().unwrap();
            b.join().unwrap();
        });
        assert_eq!(w.board.lock().unwrap().formats, original);
    }
}
