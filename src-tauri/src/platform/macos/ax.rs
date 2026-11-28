//! Thin, panic-free helpers over the Accessibility (AX) C API. Every function
//! returns `None` / empty on any AX error (including "no permission").

use std::ptr::NonNull;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType};

/// Messaging timeout applied to every app element so a hung app cannot block us.
const MESSAGING_TIMEOUT_SECS: f32 = 0.5;

/// A retained AXUIElement.
pub struct AxElement(CFRetained<AXUIElement>);

// SAFETY: AXUIElementRef is a CoreFoundation object (atomic refcount) and the
// AX API is documented as callable from any thread; we never mutate the
// element through shared state, only send AX messages with a bounded timeout.
unsafe impl Send for AxElement {}

unsafe extern "C" {
    /// Private-but-stable HIServices call mapping an AX window to its CGWindowID.
    fn _AXUIElementGetWindow(element: &AXUIElement, window_id: *mut u32) -> i32;
}

impl AxElement {
    fn new(el: CFRetained<AXUIElement>) -> Self {
        set_messaging_timeout_raw(&el, MESSAGING_TIMEOUT_SECS);
        AxElement(el)
    }
}

fn set_messaging_timeout_raw(el: &AXUIElement, secs: f32) {
    let _ = unsafe { el.set_messaging_timeout(secs) };
}

pub fn set_messaging_timeout(el: &AxElement, secs: f32) {
    set_messaging_timeout_raw(&el.0, secs);
}

/// The top-level AX element of the app with this pid.
pub fn app_element(pid: i32) -> AxElement {
    AxElement::new(unsafe { AXUIElement::new_application(pid) })
}

fn attr_value(el: &AxElement, attr: &str) -> Option<CFRetained<CFType>> {
    let name = CFString::from_str(attr);
    let mut out: *const CFType = std::ptr::null();
    let err = unsafe { el.0.copy_attribute_value(&name, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // Copy rule: we own one reference.
    NonNull::new(out as *mut CFType).map(|p| unsafe { CFRetained::from_raw(p) })
}

/// The app's focused window.
pub fn focused_window(app: &AxElement) -> Option<AxElement> {
    let v = attr_value(app, "AXFocusedWindow")?;
    let el = v.downcast::<AXUIElement>().ok()?;
    Some(AxElement::new(el))
}

/// A string-valued attribute such as `AXTitle`.
pub fn string_attr(el: &AxElement, attr: &str) -> Option<String> {
    let v = attr_value(el, attr)?;
    let s = v.downcast::<CFString>().ok()?;
    Some(s.to_string())
}

/// The `AXChildren` of an element (empty on any error).
pub fn children(el: &AxElement) -> Vec<AxElement> {
    let Some(v) = attr_value(el, "AXChildren") else {
        return Vec::new();
    };
    let Ok(arr) = v.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: AXChildren is documented as an array of AXUIElementRef.
    let arr = unsafe { arr.cast_unchecked::<AXUIElement>() };
    let mut out = Vec::new();
    for i in 0..arr.len() {
        if let Some(item) = arr.get(i) {
            out.push(AxElement::new(item));
        }
    }
    out
}

/// The CGWindowID behind an AX window element.
pub fn window_id(win: &AxElement) -> Option<u32> {
    let mut id: u32 = 0;
    let err = unsafe { _AXUIElementGetWindow(&win.0, &mut id) };
    (err == 0 && id != 0).then_some(id)
}

/// The app's `AXWindows` (empty on any error).
pub fn windows(app: &AxElement) -> Vec<AxElement> {
    let Some(v) = attr_value(app, "AXWindows") else {
        return Vec::new();
    };
    let Ok(arr) = v.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: AXWindows is documented as an array of AXUIElementRef.
    let arr = unsafe { arr.cast_unchecked::<AXUIElement>() };
    (0..arr.len()).filter_map(|i| arr.get(i)).map(AxElement::new).collect()
}

/// A boolean attribute such as `AXMinimized`.
pub fn bool_attr(el: &AxElement, attr: &str) -> Option<bool> {
    let v = attr_value(el, attr)?;
    let b = v.downcast::<CFBoolean>().ok()?;
    Some(b.value())
}

/// Sets a boolean attribute; true on success.
pub fn set_bool_attr(el: &AxElement, attr: &str, value: bool) -> bool {
    let name = CFString::from_str(attr);
    let v: &CFType = CFBoolean::new(value).as_ref();
    unsafe { el.0.set_attribute_value(&name, v) == AXError::Success }
}

/// Performs an AX action such as `AXRaise`; true on success.
pub fn perform_action(el: &AxElement, action: &str) -> bool {
    let name = CFString::from_str(action);
    unsafe { el.0.perform_action(&name) == AXError::Success }
}

/// An array-of-strings attribute such as `AXDOMClassList` (empty on any error;
/// non-string entries are skipped).
pub fn string_list_attr(el: &AxElement, attr: &str) -> Vec<String> {
    let Some(v) = attr_value(el, attr) else {
        return Vec::new();
    };
    let Ok(arr) = v.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: the array is only read through `downcast` per element below.
    let arr = unsafe { arr.cast_unchecked::<CFType>() };
    (0..arr.len())
        .filter_map(|i| arr.get(i))
        .filter_map(|item| item.downcast::<CFString>().ok())
        .map(|s| s.to_string())
        .collect()
}

/// The app's focused UI element (debug probes only).
#[cfg(debug_assertions)]
pub fn focused_element(app: &AxElement) -> Option<AxElement> {
    let v = attr_value(app, "AXFocusedUIElement")?;
    let el = v.downcast::<AXUIElement>().ok()?;
    Some(AxElement::new(el))
}

/// Selects all text of a text element through `AXSelectedTextRange` (debug
/// probes only; posts no key events). True on success.
#[cfg(debug_assertions)]
pub fn select_all_text(el: &AxElement) -> bool {
    #[repr(C)]
    struct CfRange {
        location: isize,
        length: isize,
    }
    unsafe extern "C" {
        fn AXValueCreate(the_type: u32, value: *const std::ffi::c_void) -> *mut CFType;
    }
    const AX_VALUE_CF_RANGE: u32 = 4;
    let Some(text) = string_attr(el, "AXValue") else { return false };
    let range = CfRange { location: 0, length: text.encode_utf16().count() as isize };
    // SAFETY: AXValueCreate copies the CFRange; we own the returned reference.
    let Some(v) = NonNull::new(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&range as *const CfRange).cast()) }) else {
        return false;
    };
    let v = unsafe { CFRetained::from_raw(v) };
    let name = CFString::from_str("AXSelectedTextRange");
    unsafe { el.0.set_attribute_value(&name, &v) == AXError::Success }
}
