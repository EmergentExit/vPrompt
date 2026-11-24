//! Foreground window tracking (stub: no window is ever reported or touched).

use crate::platform::{Focus, WindowHandle};

pub struct MacFocus;

impl Focus for MacFocus {
    /// Stub: "no window" (handle 0), so nothing is ever restored or pasted into.
    fn foreground(&self) -> WindowHandle {
        WindowHandle(0)
    }
    /// Stub: never activates anything.
    fn restore(&self, _h: WindowHandle) {}
}
