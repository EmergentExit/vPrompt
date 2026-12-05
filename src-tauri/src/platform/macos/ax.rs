//! Thin, panic-free helpers over the Accessibility (AX) C API. Every function
//! returns `None` / empty on any AX error (including "no permission").

use std::ptr::NonNull;

use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType};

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

/// The app's focused UI element.
pub fn focused_element(app: &AxElement) -> Option<AxElement> {
    let v = attr_value(app, "AXFocusedUIElement")?;
    let el = v.downcast::<AXUIElement>().ok()?;
    Some(AxElement::new(el))
}

/// An element-valued attribute such as `AXWindow`.
pub fn element_attr(el: &AxElement, attr: &str) -> Option<AxElement> {
    let v = attr_value(el, attr)?;
    Some(AxElement::new(v.downcast::<AXUIElement>().ok()?))
}

/// `AXStringForRange` of (location, length).
pub fn string_for_range(el: &AxElement, range: (usize, usize)) -> Option<String> {
    let param = range_value(range)?;
    let name = CFString::from_str("AXStringForRange");
    let mut out: *const CFType = std::ptr::null();
    let param: &CFType = param.as_ref();
    let err = unsafe { el.0.copy_parameterized_attribute_value(&name, param, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    let v = NonNull::new(out as *mut CFType).map(|p| unsafe { CFRetained::<CFType>::from_raw(p) })?;
    Some(v.downcast::<CFString>().ok()?.to_string())
}

/// The element that has keyboard focus, whichever app it belongs to.
pub fn system_focused_element() -> Option<AxElement> {
    focused_element(&AxElement::new(unsafe { AXUIElement::new_system_wide() }))
}

/// The pid of the app an element belongs to.
pub fn pid_of(el: &AxElement) -> Option<u32> {
    let mut pid: libc::pid_t = 0;
    let err = unsafe { el.0.pid(NonNull::from(&mut pid)) };
    (err == AXError::Success && pid > 0).then_some(pid as u32)
}

/// Whether `attr` can be set (`AXValue` of an editable field).
pub fn is_settable(el: &AxElement, attr: &str) -> bool {
    let name = CFString::from_str(attr);
    let mut settable: u8 = 0;
    let err = unsafe { el.0.is_attribute_settable(&name, NonNull::from(&mut settable)) };
    err == AXError::Success && settable != 0
}

/// An integer attribute such as `AXNumberOfCharacters`.
pub fn int_attr(el: &AxElement, attr: &str) -> Option<i64> {
    attr_value(el, attr)?.downcast::<CFNumber>().ok()?.as_i64()
}

/// Sets a string attribute (`AXSelectedText` replaces the selection); true on success.
pub fn set_string_attr(el: &AxElement, attr: &str, value: &str) -> bool {
    let name = CFString::from_str(attr);
    let v = CFString::from_str(value);
    let v: &CFType = v.as_ref();
    unsafe { el.0.set_attribute_value(&name, v) == AXError::Success }
}

/// `CFRange`: AX text ranges count UTF-16 code units.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CfRange {
    location: isize,
    length: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

/// The structure wrapped in an `AXValue` of type `ty`; None for anything else.
fn unwrap_value<T: Copy + Default>(v: &CFType, ty: AXValueType) -> Option<T> {
    let v = v.downcast_ref::<AXValue>()?;
    let mut out = T::default();
    // SAFETY: `out` has the C layout of the structure `ty` names; AXValueGetValue
    // checks the type and writes nothing on a mismatch.
    unsafe { v.value(ty, NonNull::from(&mut out).cast()) }.then_some(out)
}

fn range_value(range: (usize, usize)) -> Option<CFRetained<AXValue>> {
    let r = CfRange { location: isize::try_from(range.0).ok()?, length: isize::try_from(range.1).ok()? };
    // SAFETY: AXValueCreate copies the CFRange it points to.
    unsafe { AXValue::new(AXValueType::CFRange, NonNull::from(&r).cast()) }
}

/// A `CFRange` attribute such as `AXSelectedTextRange`: (location, length).
pub fn range_attr(el: &AxElement, attr: &str) -> Option<(usize, usize)> {
    let v = attr_value(el, attr)?;
    let r: CfRange = unwrap_value(&v, AXValueType::CFRange)?;
    Some((usize::try_from(r.location).ok()?, usize::try_from(r.length).ok()?))
}

/// Sets a `CFRange` attribute: (location, length). True when AX accepted it.
pub fn set_range_attr(el: &AxElement, attr: &str, range: (usize, usize)) -> bool {
    let Some(v) = range_value(range) else { return false };
    let name = CFString::from_str(attr);
    let v: &CFType = v.as_ref();
    unsafe { el.0.set_attribute_value(&name, v) == AXError::Success }
}

/// `AXBoundsForRange` of (location, length): (x, y, width, height) in global
/// points, origin at the top-left of the main screen.
pub fn bounds_for_range(el: &AxElement, range: (usize, usize)) -> Option<(f64, f64, f64, f64)> {
    let param = range_value(range)?;
    let name = CFString::from_str("AXBoundsForRange");
    let mut out: *const CFType = std::ptr::null();
    let param: &CFType = param.as_ref();
    let err = unsafe { el.0.copy_parameterized_attribute_value(&name, param, NonNull::from(&mut out)) };
    if err != AXError::Success {
        return None;
    }
    // Copy rule: we own one reference.
    let v = NonNull::new(out as *mut CFType).map(|p| unsafe { CFRetained::<CFType>::from_raw(p) })?;
    let r: CgRect = unwrap_value(&v, AXValueType::CGRect)?;
    Some((r.origin.x, r.origin.y, r.size.width, r.size.height))
}

/// `AXPosition` and `AXSize`: (x, y, width, height) in global points, origin at
/// the top-left of the main screen.
pub fn frame(el: &AxElement) -> Option<(f64, f64, f64, f64)> {
    let (p, s) = (attr_value(el, "AXPosition")?, attr_value(el, "AXSize")?);
    let p: CgPoint = unwrap_value(&p, AXValueType::CGPoint)?;
    let s: CgSize = unwrap_value(&s, AXValueType::CGSize)?;
    Some((p.x, p.y, s.width, s.height))
}

/// Selects all text of a text element through `AXSelectedTextRange` (debug
/// probes only; posts no key events). True on success.
#[cfg(debug_assertions)]
pub fn select_all_text(el: &AxElement) -> bool {
    let Some(text) = string_attr(el, "AXValue") else { return false };
    set_range_attr(el, "AXSelectedTextRange", (0, text.encode_utf16().count()))
}
