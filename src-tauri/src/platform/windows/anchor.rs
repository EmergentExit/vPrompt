//! Where the text caret or the focused input is, via UI Automation. None on
//! any error: the overlay then falls back to the remembered position.

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationTextRange, UIA_TextPatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::Interface;

use crate::platform::{Anchor, InputAnchor, ScreenRect};

pub struct WinAnchor;

/// Runs `f` inside an STA that was initialized here (and only then uninitialized).
fn com<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok().flatten();
    if init.is_ok() {
        unsafe { CoUninitialize() };
    }
    r
}

/// The first rectangle of a text range (x, y, w, h), unless it is empty.
fn first_rect(range: &IUIAutomationTextRange) -> Option<(i32, i32, u32, u32)> {
    unsafe {
        let arr = range.GetBoundingRectangles().ok()?;
        if arr.is_null() {
            return None;
        }
        let mut out = None;
        let (lo, hi) = (SafeArrayGetLBound(arr, 1).ok()?, SafeArrayGetUBound(arr, 1).ok()?);
        if hi >= lo + 3 {
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            if SafeArrayAccessData(arr, &mut p).is_ok() {
                let d = p as *const f64;
                let (x, y, w, h) = (*d, *d.add(1), *d.add(2), *d.add(3));
                let _ = SafeArrayUnaccessData(arr);
                if w > 0.0 && h > 0.0 {
                    out = Some((x as i32, y as i32, w as u32, h as u32));
                }
            }
        }
        let _ = SafeArrayDestroy(arr);
        out
    }
}

impl InputAnchor for WinAnchor {
    fn anchor(&self) -> Option<Anchor> {
        com(|| unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = auto.GetFocusedElement().ok()?;
            // The focused element must belong to the foreground window, or it is
            // a leftover of another app.
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if el.CurrentProcessId().ok()?.unsigned_abs() != pid {
                return None;
            }
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return None;
            }
            let pat: IUIAutomationTextPattern = el.GetCurrentPattern(UIA_TextPatternId).ok()?.cast().ok()?;
            if let Ok(sel) = pat.GetSelection() {
                if sel.Length().unwrap_or(0) > 0 {
                    if let Ok(r) = sel.GetElement(0) {
                        if let Some((x, y, _w, h)) = first_rect(&r) {
                            return Some(Anchor::Caret { x, y, h });
                        }
                    }
                }
            }
            let rc = el.CurrentBoundingRectangle().ok()?;
            let field = ScreenRect {
                x: rc.left,
                y: rc.top,
                w: (rc.right - rc.left).max(0) as u32,
                h: (rc.bottom - rc.top).max(0) as u32,
            };
            // The caller decides whether the field is a useful anchor (it knows
            // the work area).
            Some(Anchor::Field(field))
        })
    }
}
