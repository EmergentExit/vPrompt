//! Clipboard snapshot/restore for the reply selection fallback (stub: reads
//! nothing and refuses to snapshot, so the fallback never overwrites the
//! clipboard).

use crate::platform::{ClipboardSnapshot, ClipboardStore, PlatformError, Result};

pub struct MacClipboardStore;

fn not_implemented() -> PlatformError {
    PlatformError("not implemented".into())
}

impl ClipboardStore for MacClipboardStore {
    fn sequence(&self) -> u32 {
        0
    }
    fn snapshot(&self) -> Result<ClipboardSnapshot> {
        Err(not_implemented())
    }
    fn restore(&self, _s: &ClipboardSnapshot) -> Result<()> {
        Err(not_implemented())
    }
    fn text(&self) -> Option<String> {
        None
    }
}
