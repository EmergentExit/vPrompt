//! Foreground window tracking, window info and focus restore on macOS.
//!
//! `WindowHandle` encodes the frontmost app's pid (low 32 bits) and its
//! focused window's CGWindowID (high 32 bits, 0 when unreadable).

use std::time::Duration;

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

use super::{ax, permissions};
use crate::platform::{Focus, WindowHandle, WindowInfo};

/// System queries behind the focus/paste logic, replaceable in tests.
pub(crate) trait MacSys {
    fn frontmost_pid(&self) -> Option<u32>;
    fn ax_trusted(&self) -> bool;
    fn secure_input(&self) -> bool;
    fn modifiers_down(&self) -> bool;
    fn post_cmd_key(&self, keycode: u16) -> bool;
    fn sleep(&self, d: Duration);
}

pub(crate) struct RealSys;

impl MacSys for RealSys {
    fn frontmost_pid(&self) -> Option<u32> {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        u32::try_from(app.processIdentifier()).ok().filter(|p| *p != 0)
    }
    fn ax_trusted(&self) -> bool {
        permissions::accessibility_trusted()
    }
    // Task 8: real IsSecureEventInputEnabled; until then "secure" so nothing is pasted.
    fn secure_input(&self) -> bool {
        true
    }
    // Task 8: real CGEventSourceFlagsState check.
    fn modifiers_down(&self) -> bool {
        false
    }
    // Task 8: real CGEventPost; until then never posts anything.
    fn post_cmd_key(&self, _keycode: u16) -> bool {
        false
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// Pure assembly of a `WindowInfo`; None when the process name is unknown.
fn info_from(process: Option<String>, title: Option<String>) -> Option<WindowInfo> {
    let process = process.filter(|p| !p.is_empty())?;
    Some(WindowInfo { process, title: title.unwrap_or_default() })
}

pub struct MacFocus;

fn running_app(pid: u32) -> Option<objc2::rc::Retained<NSRunningApplication>> {
    let pid = i32::try_from(pid).ok()?;
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
}

fn process_name(pid: u32) -> Option<String> {
    let app = running_app(pid)?;
    let url = app.executableURL()?;
    url.lastPathComponent()?.to_string().into()
}

impl Focus for MacFocus {
    fn foreground(&self) -> WindowHandle {
        let Some(pid) = RealSys.frontmost_pid() else {
            return WindowHandle(0);
        };
        let wid = ax::focused_window(&ax::app_element(pid as i32))
            .and_then(|w| ax::window_id(&w))
            .unwrap_or(0);
        WindowHandle::mac(pid, wid)
    }

    fn window_info(&self, h: WindowHandle) -> Option<WindowInfo> {
        if h.0 == 0 {
            return None;
        }
        let pid = h.pid();
        let title = if RealSys.ax_trusted() {
            ax::focused_window(&ax::app_element(pid as i32)).and_then(|w| ax::string_attr(&w, "AXTitle"))
        } else {
            None
        };
        info_from(process_name(pid), title)
    }

    /// Best effort: activate the app, then raise the remembered window.
    fn restore(&self, h: WindowHandle) {
        if h.0 == 0 {
            return;
        }
        let Some(app) = running_app(h.pid()) else {
            return;
        };
        #[allow(deprecated)] // no effect on 14+, needed on 13
        // IgnoringOtherApps: a background process needs it on 13; on 14+ it is ignored and plain activation worked in the live probe.
        app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
        let wid = h.window_id();
        if wid == 0 || !RealSys.ax_trusted() {
            return;
        }
        let app_el = ax::app_element(h.pid() as i32);
        let Some(win) = ax::windows(&app_el).into_iter().find(|w| ax::window_id(w) == Some(wid)) else {
            return;
        };
        if ax::bool_attr(&win, "AXMinimized") == Some(true) {
            ax::set_bool_attr(&win, "AXMinimized", false);
        }
        ax::perform_action(&win, "AXRaise");
        ax::set_bool_attr(&win, "AXMain", true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Fake system for tests; records posted keys.
    pub(crate) struct FakeSys {
        pub trusted: bool,
        pub posted: RefCell<Vec<u16>>,
    }
    impl MacSys for FakeSys {
        fn frontmost_pid(&self) -> Option<u32> {
            Some(1)
        }
        fn ax_trusted(&self) -> bool {
            self.trusted
        }
        fn secure_input(&self) -> bool {
            false
        }
        fn modifiers_down(&self) -> bool {
            false
        }
        fn post_cmd_key(&self, k: u16) -> bool {
            self.posted.borrow_mut().push(k);
            true
        }
        fn sleep(&self, _d: Duration) {}
    }

    /// Mirrors the trust gating of `window_info` using the fake.
    fn info_with(sys: &dyn MacSys) -> Option<WindowInfo> {
        let title = sys.ax_trusted().then(|| "Doc".to_string());
        info_from(Some("TextEdit".into()), title)
    }

    #[test]
    fn handle_roundtrips_pid_and_window() {
        let h = WindowHandle::mac(4242, 77);
        assert_eq!((h.pid(), h.window_id()), (4242, 77));
        let h = WindowHandle::mac(u32::MAX, u32::MAX);
        assert_eq!((h.pid(), h.window_id()), (u32::MAX, u32::MAX));
    }

    #[test]
    fn window_info_without_ax_has_empty_title() {
        let sys = FakeSys { trusted: false, posted: RefCell::new(vec![]) };
        let i = info_with(&sys).unwrap();
        assert_eq!(i.process, "TextEdit");
        assert_eq!(i.title, "");
        let sys = FakeSys { trusted: true, posted: RefCell::new(vec![]) };
        assert_eq!(info_with(&sys).unwrap().title, "Doc");
    }

    #[test]
    fn zero_handle_has_no_info() {
        assert_eq!(MacFocus.window_info(WindowHandle(0)), None);
        assert_eq!(info_from(None, Some("x".into())), None);
    }
}
