//! Full clipboard snapshot / restore and synthetic Ctrl+C, for the reply
//! assistant's selection fallback.
//!
//! Every format backed by global memory is copied byte for byte (text, rich
//! text, HTML, DIB images, file lists, private app formats). GDI-handle formats
//! (CF_BITMAP, metafiles, palettes) are skipped: Windows synthesizes CF_BITMAP
//! from CF_DIB again. Snapshots above `MAX_BYTES` are refused, so the selection
//! fallback is not used rather than losing part of the user's clipboard.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    VK_RWIN,
};
use windows::core::w;

use crate::platform::{ClipboardSnapshot, ClipboardStore, Keys, PlatformError, Result, err};

/// Largest clipboard content that is snapshotted (bytes over all formats).
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Formats whose data is a GDI handle or owner-drawn, not global memory.
const HANDLE_FORMATS: [u32; 8] = [
    2,    // CF_BITMAP
    3,    // CF_METAFILEPICT
    9,    // CF_PALETTE
    14,   // CF_ENHMETAFILE
    0x80, // CF_OWNERDISPLAY
    0x82, // CF_DSPBITMAP
    0x83, // CF_DSPMETAFILEPICT
    0x8E, // CF_DSPENHMETAFILE
];

fn is_memory_format(f: u32) -> bool {
    // 0x300..=0x3FF: CF_GDIOBJFIRST..LAST (GDI objects).
    !HANDLE_FORMATS.contains(&f) && !(0x300..=0x3FF).contains(&f)
}

/// Opens the clipboard; it can be briefly held by another app (retry ~0.5 s).
struct Open;
impl Open {
    fn new() -> Result<Open> {
        let t = Instant::now();
        loop {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Open);
            }
            if t.elapsed() > Duration::from_millis(500) {
                return Err(PlatformError("clipboard busy".into()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn read_global(h: HANDLE) -> Option<Vec<u8>> {
    let g = HGLOBAL(h.0);
    unsafe {
        let n = GlobalSize(g);
        if n == 0 {
            return None;
        }
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, n).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}

fn put_global(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| err("clipboard alloc", e))?;
        let p = GlobalLock(g) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            return Err(PlatformError("clipboard lock".into()));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(g);
        // On success the system owns the memory.
        if let Err(e) = SetClipboardData(format, Some(HANDLE(g.0))) {
            let _ = GlobalFree(Some(g));
            return Err(err("clipboard set", e));
        }
        Ok(())
    }
}

pub struct WinClipboardStore;

impl ClipboardStore for WinClipboardStore {
    fn sequence(&self) -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn snapshot(&self) -> Result<ClipboardSnapshot> {
        let _open = Open::new()?;
        let mut formats = Vec::new();
        let mut total = 0usize;
        let mut f = 0u32;
        loop {
            f = unsafe { EnumClipboardFormats(f) };
            if f == 0 {
                break;
            }
            if !is_memory_format(f) {
                continue;
            }
            let Ok(h) = (unsafe { GetClipboardData(f) }) else { continue };
            if h.is_invalid() {
                continue;
            }
            if let Some(bytes) = read_global(h) {
                total += bytes.len();
                if total > MAX_BYTES {
                    return Err(PlatformError("clipboard too large to restore".into()));
                }
                formats.push((f, bytes));
            }
        }
        Ok(ClipboardSnapshot { formats })
    }

    fn restore(&self, s: &ClipboardSnapshot) -> Result<()> {
        let _open = Open::new()?;
        unsafe { EmptyClipboard() }.map_err(|e| err("clipboard empty", e))?;
        let mut last = Ok(());
        for (f, bytes) in &s.formats {
            if let Err(e) = put_global(*f, bytes) {
                last = Err(e);
            }
        }
        // Keep the restore out of clipboard history / cloud clipboard (Win+V).
        let exclude = unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
        if exclude != 0 {
            let _ = put_global(exclude, &[0]);
        }
        last
    }

    fn text(&self) -> Option<String> {
        arboard::Clipboard::new().ok()?.get_text().ok()
    }
}

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } } }
}

pub(crate) const MODIFIERS: [VIRTUAL_KEY; 8] = [VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN];

pub(crate) fn down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

pub struct WinKeys;

impl Keys for WinKeys {
    fn release_modifiers(&self, max: Duration) {
        let t = Instant::now();
        while MODIFIERS.iter().any(|m| down(*m)) && t.elapsed() < max {
            std::thread::sleep(Duration::from_millis(10));
        }
        let held: Vec<INPUT> = MODIFIERS.iter().filter(|m| down(**m)).map(|m| key(*m, KEYEVENTF_KEYUP)).collect();
        if !held.is_empty() {
            unsafe { SendInput(&held, std::mem::size_of::<INPUT>() as i32) };
        }
    }

    fn send_copy(&self) {
        let c = VIRTUAL_KEY(0x43);
        let none = KEYBD_EVENT_FLAGS(0);
        let inputs = [key(VK_CONTROL, none), key(c, none), key(c, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_formats_are_not_copied_as_memory() {
        assert!(is_memory_format(13)); // CF_UNICODETEXT
        assert!(is_memory_format(8)); // CF_DIB
        assert!(is_memory_format(0xC123)); // registered formats (HTML, RTF, ...)
        assert!(!is_memory_format(2)); // CF_BITMAP
        assert!(!is_memory_format(14)); // CF_ENHMETAFILE
        assert!(!is_memory_format(0x305)); // GDI object range
    }

    /// Snapshot, overwrite, restore, compare: run with `--ignored` (touches the real clipboard,
    /// and puts the original back).
    #[test]
    #[ignore]
    fn real_clipboard_roundtrip() {
        let s = WinClipboardStore;
        let before = s.snapshot().expect("snapshot");
        arboard::Clipboard::new().unwrap().set_text("vPrompt clipboard roundtrip".to_string()).unwrap();
        assert_eq!(s.text().as_deref(), Some("vPrompt clipboard roundtrip"));
        s.restore(&before).expect("restore");
        let after = s.snapshot().expect("snapshot after");
        let fmts = |x: &ClipboardSnapshot| x.formats.iter().map(|(f, _)| *f).collect::<Vec<_>>();
        println!("formats before {:?}, after {:?}", fmts(&before), fmts(&after));
        for (f, b) in &before.formats {
            let a = after.formats.iter().find(|(g, _)| g == f).map(|(_, b)| b);
            assert_eq!(a, Some(b), "format {f} restored");
        }
    }

    /// End to end against Notepad: select all, synthetic Ctrl+C, clipboard restored.
    /// Keys are only sent when Notepad really is the foreground window.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn selection_copy_from_notepad() {
        use crate::platform::Focus;
        use crate::platform::windows::focus::WinFocus;
        let dir = std::env::current_dir().unwrap().join("../target/selection-probe");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("probe.txt");
        std::fs::write(&file, "Can you join the 3pm call with the client?").unwrap();
        let before = WinClipboardStore.snapshot().expect("snapshot");
        let mut child = std::process::Command::new("notepad.exe").arg(&file).spawn().expect("notepad");
        let mut ok = false;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            let f = WinFocus;
            let info = f.window_info(f.foreground()).unwrap_or_default();
            if info.process.eq_ignore_ascii_case("notepad.exe") && info.title.contains("probe") {
                ok = true;
                break;
            }
        }
        if !ok {
            let _ = child.kill();
            println!("notepad did not come to the foreground; skipped (no keys sent)");
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
        let a = VIRTUAL_KEY(0x41);
        let none = KEYBD_EVENT_FLAGS(0);
        let sel = [key(VK_CONTROL, none), key(a, none), key(a, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
        unsafe { SendInput(&sel, std::mem::size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(200));
        let got = crate::selection::copy_selection(&WinClipboardStore, &WinKeys, crate::selection::Timing::default(), &|| true);
        let after = WinClipboardStore.snapshot().expect("snapshot after");
        // Only our own child is closed; the Store Notepad may keep its window
        // in another process; close the probe tab by hand then.
        let _ = child.kill();
        println!("selection: {got:?}");
        assert_eq!(got.as_deref(), Some("Can you join the 3pm call with the client?"));
        for (f, b) in &before.formats {
            let a = after.formats.iter().find(|(g, _)| g == f).map(|(_, b)| b);
            assert_eq!(a, Some(b), "format {f} restored");
        }
        println!("clipboard restored ({} formats)", before.formats.len());
    }
}
