//! Reading and selecting in the focused text field via UI Automation.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_TextPatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::Interface;

use crate::insert::readable;
use crate::platform::windows::uia::com;
use crate::platform::{FieldText, TextField, WindowHandle};

pub struct WinTextField;

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    }
}

/// The focused element's text pattern, when it belongs to `h`, is not a
/// password box and supports UI Automation text.
fn pattern(h: WindowHandle) -> Option<IUIAutomationTextPattern> {
    com(|| unsafe {
        let hwnd = HWND(h.0 as *mut _);
        if h.0 == 0 || GetForegroundWindow() != hwnd {
            return None;
        }
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let el = auto.GetFocusedElement().ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if el.CurrentProcessId().ok()?.unsigned_abs() != pid {
            return None;
        }
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
            return None;
        }
        el.GetCurrentPattern(UIA_TextPatternId).ok()?.cast().ok()
    })
}

fn select_in(pat: &IUIAutomationTextPattern, start: usize, end: usize) -> bool {
    unsafe {
        let Ok(doc) = pat.DocumentRange() else { return false };
        let Ok(len) = doc.CompareEndpoints(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start) else {
            return false;
        };
        let Ok(r) = doc.Clone() else { return false };
        if r.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, start as i32).is_err() {
            return false;
        }
        if r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, end as i32 - len).is_err() {
            return false;
        }
        r.Select().is_ok()
    }
}

impl TextField for WinTextField {
    fn read(&self, h: WindowHandle) -> Option<FieldText> {
        let pat = pattern(h)?;
        let doc = unsafe { pat.DocumentRange() }.ok()?;
        let text = unsafe { doc.GetText(-1) }.ok()?.to_string();
        readable(&text).then_some(FieldText { text })
    }

    fn selection(&self, h: WindowHandle) -> Option<(usize, usize)> {
        let pat = pattern(h)?;
        unsafe {
            let doc = pat.DocumentRange().ok()?;
            let sel = pat.GetSelection().ok()?;
            if sel.Length().unwrap_or(0) < 1 {
                return None;
            }
            let r = sel.GetElement(0).ok()?;
            let s = r.CompareEndpoints(TextPatternRangeEndpoint_Start, &doc, TextPatternRangeEndpoint_Start).ok()?;
            let e = r.CompareEndpoints(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start).ok()?;
            Some((s.max(0) as usize, e.max(0) as usize))
        }
    }

    fn select(&self, h: WindowHandle, start: usize, end: usize) -> bool {
        pattern(h).is_some_and(|p| select_in(&p, start, end))
    }

    fn delete_range(&self, h: WindowHandle, start: usize, end: usize) -> bool {
        if !self.select(h, start, end) {
            return false;
        }
        let vk = VIRTUAL_KEY(0x2E); // VK_DELETE
        let inputs = [key(vk, KEYBD_EVENT_FLAGS(0)), key(vk, KEYEVENTF_KEYUP)];
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) as usize == inputs.len() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: prints what the probe sees for the focused window. Put Notepad in
    /// front with a caret in the text first.
    #[test]
    #[ignore]
    fn live_field_probe() {
        let h = WindowHandle(unsafe { GetForegroundWindow() }.0 as isize);
        let f = WinTextField;
        println!("hwnd={}", h.0);
        println!("read={:?}", f.read(h).map(|t| t.text.chars().take(80).collect::<String>()));
        println!("selection={:?}", f.selection(h));
    }
}
