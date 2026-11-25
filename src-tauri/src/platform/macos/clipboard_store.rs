//! Clipboard snapshot/restore for the reply selection fallback, on the general
//! NSPasteboard. Every item and every type that has data is copied byte for
//! byte; snapshots above `MAX_SNAPSHOT_BYTES` are refused so the fallback is
//! not used rather than losing part of the user's clipboard. NSPasteboard
//! calls are fine from any thread.

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSArray, NSData, NSString};

use crate::platform::{ClipFormat, ClipboardSnapshot, ClipboardStore, MAX_SNAPSHOT_BYTES, PlatformError, Result};

pub struct MacClipboardStore;

/// Items (each a list of type/data pairs) into a snapshot; Err above `max` bytes.
pub(crate) fn snapshot_from(items: Vec<Vec<(String, Vec<u8>)>>, max: usize) -> Result<ClipboardSnapshot> {
    let mut total = 0usize;
    let mut formats = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        for (uti, bytes) in item {
            total = total.saturating_add(bytes.len());
            if total > max {
                return Err(PlatformError("clipboard too large".into()));
            }
            formats.push((ClipFormat { item: i as u32, uti }, bytes));
        }
    }
    Ok(ClipboardSnapshot { formats })
}

/// The snapshot back as items, in the original order.
pub(crate) fn items_of(s: &ClipboardSnapshot) -> Vec<Vec<(String, Vec<u8>)>> {
    let mut items: Vec<Vec<(String, Vec<u8>)>> = Vec::new();
    let mut last = None;
    for (f, bytes) in &s.formats {
        if last != Some(f.item) {
            items.push(Vec::new());
            last = Some(f.item);
        }
        items.last_mut().expect("pushed above").push((f.uti.clone(), bytes.clone()));
    }
    items
}

const TEXT_UTI: &str = "public.utf8-plain-text";

impl ClipboardStore for MacClipboardStore {
    fn sequence(&self) -> u32 {
        NSPasteboard::generalPasteboard().changeCount() as u32
    }

    fn snapshot(&self) -> Result<ClipboardSnapshot> {
        let pb = NSPasteboard::generalPasteboard();
        let mut items = Vec::new();
        if let Some(list) = pb.pasteboardItems() {
            for item in list.iter() {
                let mut types = Vec::new();
                for t in item.types().iter() {
                    // Types whose data is nil (promised, unavailable) are skipped.
                    if let Some(d) = item.dataForType(&t) {
                        types.push((t.to_string(), d.to_vec()));
                    }
                }
                items.push(types);
            }
        }
        snapshot_from(items, MAX_SNAPSHOT_BYTES)
    }

    fn restore(&self, s: &ClipboardSnapshot) -> Result<()> {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let mut objects = Vec::new();
        for item in items_of(s) {
            let it = NSPasteboardItem::new();
            for (uti, bytes) in item {
                if !it.setData_forType(&NSData::with_bytes(&bytes), &NSString::from_str(&uti)) {
                    return Err(PlatformError(format!("clipboard: cannot restore a {uti} entry")));
                }
            }
            objects.push(ProtocolObject::from_retained(it));
        }
        if objects.is_empty() {
            return Ok(());
        }
        if pb.writeObjects(&NSArray::from_retained_slice(&objects)) {
            Ok(())
        } else {
            Err(PlatformError("clipboard: write refused".into()))
        }
    }

    fn text(&self) -> Option<String> {
        NSPasteboard::generalPasteboard().stringForType(&NSString::from_str(TEXT_UTI)).map(|s| s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_by_two() -> Vec<Vec<(String, Vec<u8>)>> {
        vec![
            vec![("public.utf8-plain-text".into(), b"one".to_vec()), ("public.html".into(), b"<b>one</b>".to_vec())],
            vec![("public.png".into(), vec![0, 1, 2, 255]), ("com.example.private".into(), vec![])],
        ]
    }

    #[test]
    fn multi_item_roundtrip() {
        let items = two_by_two();
        let snap = snapshot_from(items.clone(), 1024).unwrap();
        assert_eq!(snap.formats.len(), 4);
        assert_eq!(snap.formats[2].0, ClipFormat { item: 1, uti: "public.png".into() });
        assert_eq!(items_of(&snap), items);
    }

    #[test]
    fn snapshot_over_limit_is_err_and_clipboard_untouched() {
        let items = vec![vec![("public.png".to_string(), vec![7u8; 11])]];
        assert!(snapshot_from(items.clone(), 10).is_err());
        assert!(snapshot_from(items, 11).is_ok());
    }

    #[test]
    fn empty_pasteboard_gives_empty_snapshot() {
        let snap = snapshot_from(Vec::new(), 10).unwrap();
        assert!(snap.formats.is_empty());
        assert!(items_of(&snap).is_empty());
    }

    /// Live: snapshot the real clipboard, overwrite it, restore, compare. Run with
    /// `--ignored`; leaves the clipboard as it was.
    #[test]
    #[ignore]
    fn real_clipboard_roundtrip() {
        use crate::platform::Clipboard;
        let store = MacClipboardStore;
        let before = store.snapshot().unwrap();
        let seq = store.sequence();
        crate::platform::macos::clipboard::MacClipboard.set_text("vPrompt clipboard roundtrip test").unwrap();
        assert_ne!(store.sequence(), seq, "sequence moves when the clipboard changes");
        assert_eq!(store.text().as_deref(), Some("vPrompt clipboard roundtrip test"));
        store.restore(&before).unwrap();
        assert_eq!(store.snapshot().unwrap(), before);
    }
}
