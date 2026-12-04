//! COM apartment handling shared by the UI Automation probes.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

/// Runs `f` inside an STA that was initialized here (and only then uninitialized).
pub(crate) fn com<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok().flatten();
    if init.is_ok() {
        unsafe { CoUninitialize() };
    }
    r
}
