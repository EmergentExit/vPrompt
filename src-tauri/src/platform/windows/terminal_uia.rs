//! Windows Terminal text via UI Automation. Returns None on any error.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};
use windows::core::Interface;

use crate::platform::TerminalReader;

const WT_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";

pub struct UiaTerminalReader;

fn foreground_class() -> Option<String> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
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
    lines[start..].join("\n")
}

fn read_uia() -> Option<String> {
    unsafe {
        let auto: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let el = auto.GetFocusedElement().ok()?;
        let pat: IUIAutomationTextPattern =
            el.GetCurrentPattern(UIA_TextPatternId).ok()?.cast().ok()?;
        let text = pat.DocumentRange().ok()?.GetText(-1).ok()?;
        Some(text.to_string())
    }
}

impl TerminalReader for UiaTerminalReader {
    fn foreground_terminal_text(&self, max_lines: usize) -> Option<String> {
        if foreground_class()? != WT_CLASS {
            return None;
        }
        // Apartment-threaded COM init per call. Uninitialize only if we initialized
        // (RPC_E_CHANGED_MODE means another mode is already active on this thread).
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let result = std::panic::catch_unwind(read_uia).ok().flatten();
        if init.is_ok() {
            unsafe { CoUninitialize() };
        }
        let text = result?;
        let out = last_lines(text.trim_end(), max_lines);
        if out.is_empty() { None } else { Some(out) }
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
}
