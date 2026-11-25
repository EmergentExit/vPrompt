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

/// Builds a snapshot with a running byte total: an entry that would pass `max`
/// is refused before its bytes are copied.
pub(crate) struct SnapshotBuilder {
    max: usize,
    total: usize,
    formats: Vec<(ClipFormat, Vec<u8>)>,
    nil_types: usize,
}

impl SnapshotBuilder {
    pub(crate) fn new(max: usize) -> Self {
        Self { max, total: 0, formats: Vec::new(), nil_types: 0 }
    }

    /// Adds `len` bytes of `uti` in item `item`; `copy` runs only within the cap.
    pub(crate) fn push(&mut self, item: u32, uti: String, len: usize, copy: impl FnOnce() -> Vec<u8>) -> Result<()> {
        let total = self.total.saturating_add(len);
        if total > self.max {
            return Err(PlatformError("clipboard too large".into()));
        }
        self.total = total;
        self.formats.push((ClipFormat { item, uti }, copy()));
        Ok(())
    }

    /// A type whose data is nil (promised, unavailable): skipped, only counted.
    pub(crate) fn skip_nil(&mut self) {
        self.nil_types += 1;
    }

    /// The snapshot and how many nil-data types were skipped.
    pub(crate) fn finish(self) -> (ClipboardSnapshot, usize) {
        (ClipboardSnapshot { formats: self.formats }, self.nil_types)
    }
}

/// Items (each a list of type/data pairs) into a snapshot; Err above `max` bytes.
#[cfg(test)]
pub(crate) fn snapshot_from(items: Vec<Vec<(String, Vec<u8>)>>, max: usize) -> Result<ClipboardSnapshot> {
    let mut b = SnapshotBuilder::new(max);
    for (i, item) in items.into_iter().enumerate() {
        for (uti, bytes) in item {
            b.push(i as u32, uti, bytes.len(), || bytes)?;
        }
    }
    Ok(b.finish().0)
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
        let mut b = SnapshotBuilder::new(MAX_SNAPSHOT_BYTES);
        if let Some(list) = pb.pasteboardItems() {
            for (i, item) in list.iter().enumerate() {
                for t in item.types().iter() {
                    match item.dataForType(&t) {
                        Some(d) => b.push(i as u32, t.to_string(), d.len(), || d.to_vec())?,
                        None => b.skip_nil(),
                    }
                }
            }
        }
        let (snap, nil) = b.finish();
        if nil > 0 {
            // Count only: never type names or content.
            crate::logging::info(&format!("clipboard snapshot: {nil} type(s) without data skipped"));
        }
        Ok(snap)
    }

    fn restore(&self, s: &ClipboardSnapshot) -> Result<()> {
        // Build every item first: a failure leaves the current clipboard as it is.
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
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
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
    fn over_cap_entry_is_refused_before_it_is_copied() {
        let mut b = SnapshotBuilder::new(10);
        b.push(0, "public.utf8-plain-text".into(), 6, || vec![1; 6]).unwrap();
        let r = b.push(0, "public.png".into(), 5, || panic!("copied past the cap"));
        assert!(r.is_err());
        // A huge length never overflows the running total.
        let mut b = SnapshotBuilder::new(10);
        b.push(0, "a".into(), 4, || vec![0; 4]).unwrap();
        assert!(b.push(0, "b".into(), usize::MAX, || panic!("copied")).is_err());
    }

    #[test]
    fn nil_types_are_counted_not_stored() {
        let mut b = SnapshotBuilder::new(100);
        b.skip_nil();
        b.push(0, "public.html".into(), 2, || b"<b".to_vec()).unwrap();
        b.skip_nil();
        let (snap, nil) = b.finish();
        assert_eq!(nil, 2);
        assert_eq!(snap.formats.len(), 1);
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
