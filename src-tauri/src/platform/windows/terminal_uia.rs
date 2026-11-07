//! Windows Terminal text via UI Automation. Returns None on any error.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    TreeScope_Descendants, UIA_IsOffscreenPropertyId, UIA_IsTextPatternAvailablePropertyId,
    UIA_TextPatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, IsWindow};
use windows::core::Interface;

use crate::platform::{TerminalReader, WindowHandle};

const WT_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";

pub struct UiaTerminalReader;

fn class_of(hwnd: HWND) -> Option<String> {
    unsafe {
        if hwnd.0.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let n = GetClassNameW(hwnd, &mut buf);
        if n <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn last_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("
")
}

fn element_text(el: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let pat: IUIAutomationTextPattern =
            el.GetCurrentPattern(UIA_TextPatternId).ok()?.cast().ok()?;
        let text = pat.DocumentRange().ok()?.GetText(-1).ok()?;
        Some(text.to_string())
    }
}

fn automation() -> Option<IUIAutomation> {
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() }
}

/// Text of the focused element (the foreground terminal's active pane).
fn read_focused() -> Option<String> {
    let auto = automation()?;
    let el = unsafe { auto.GetFocusedElement() }.ok()?;
    element_text(&el)
}

/// Visible text-pattern elements inside `hwnd` as (class name, text).
fn window_texts(hwnd: HWND) -> Option<Vec<(String, String)>> {
    let auto = automation()?;
    unsafe {
        let root = auto.ElementFromHandle(hwnd).ok()?;
        let has_text = auto
            .CreatePropertyCondition(UIA_IsTextPatternAvailablePropertyId, &VARIANT::from(true))
            .ok()?;
        let visible = auto.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false)).ok()?;
        let cond = auto.CreateAndCondition(&has_text, &visible).ok()?;
        let all = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let mut out = Vec::new();
        for i in 0..all.Length().ok()? {
            let Ok(el) = all.GetElement(i) else { continue };
            let class = el.CurrentClassName().map(|c| c.to_string()).unwrap_or_default();
            if let Some(t) = element_text(&el) {
                out.push((class, t));
            }
        }
        Some(out)
    }
}

/// The terminal buffer of a window that is not in front: the visible
/// `TermControl` (Windows Terminal's text area), else the longest text (tab
/// titles are also text elements).
fn read_window(hwnd: HWND) -> Option<String> {
    let texts = window_texts(hwnd)?;
    let term = texts.iter().find(|(c, _)| c.contains("TermControl")).map(|(_, t)| t.clone());
    term.or_else(|| texts.into_iter().map(|(_, t)| t).max_by_key(|t| t.len()))
}

/// Runs `read` with apartment-threaded COM, catching panics. Uninitialize only
/// if we initialized (RPC_E_CHANGED_MODE means another mode is already active).
fn with_com(read: impl FnOnce() -> Option<String> + std::panic::UnwindSafe, max_lines: usize) -> Option<String> {
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let result = std::panic::catch_unwind(read).ok().flatten();
    if init.is_ok() {
        unsafe { CoUninitialize() };
    }
    let text = result?;
    let out = last_lines(text.trim_end(), max_lines);
    if out.is_empty() { None } else { Some(out) }
}

impl TerminalReader for UiaTerminalReader {
    fn foreground_terminal_text(&self, max_lines: usize) -> Option<String> {
        if class_of(unsafe { GetForegroundWindow() })? != WT_CLASS {
            return None;
        }
        with_com(read_focused, max_lines)
    }

    fn terminal_text_of(&self, h: WindowHandle, max_lines: usize) -> Option<String> {
        let hwnd = HWND(h.0 as *mut _);
        if h.0 == 0 || !unsafe { IsWindow(Some(hwnd)) }.as_bool() || class_of(hwnd)? != WT_CLASS {
            return None;
        }
        let raw = h.0;
        with_com(move || read_window(HWND(raw as *mut _)), max_lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_lines_keeps_tail() {
        assert_eq!(last_lines("a\nb\nc\nd", 2), "c\nd");
        assert_eq!(last_lines("a", 5), "a");
    }

    /// Reads the first Windows Terminal window by handle (not in front). Run with `--ignored`.
    #[test]
    #[ignore]
    fn terminal_text_of_background_wt_window() {
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        use windows::core::w;
        let hwnd = unsafe { FindWindowW(w!("CASCADIA_HOSTING_WINDOW_CLASS"), None) };
        let Ok(hwnd) = hwnd else {
            println!("no Windows Terminal window open");
            return;
        };
        let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for (c, t) in window_texts(hwnd).unwrap_or_default() {
            println!("candidate class={c:?} chars={}", t.chars().count());
        }
        let t = UiaTerminalReader.terminal_text_of(WindowHandle(hwnd.0 as isize), 5);
        println!("terminal_text_of: {t:?}");
        assert!(t.is_some());
        assert!(UiaTerminalReader.terminal_text_of(WindowHandle(0), 5).is_none());
    }
}
