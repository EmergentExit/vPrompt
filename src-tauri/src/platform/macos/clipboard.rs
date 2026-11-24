use std::{thread, time::Duration};

use crate::platform::{Clipboard, Result, err};

/// Plain-text clipboard writer (arboard, NSPasteboard underneath).
pub struct MacClipboard;

impl Clipboard for MacClipboard {
    /// Retries 5 times, 50 ms apart, like the Windows writer.
    fn set_text(&self, s: &str) -> Result<()> {
        let mut last = None;
        for i in 0..5 {
            if i > 0 {
                thread::sleep(Duration::from_millis(50));
            }
            match arboard::Clipboard::new().and_then(|mut c| c.set_text(s.to_string())) {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(e),
            }
        }
        Err(err("clipboard", last.expect("at least one attempt")))
    }
}
