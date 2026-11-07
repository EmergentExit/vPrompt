use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, IsWindow, SW_RESTORE, SetForegroundWindow, ShowWindow,
};

use crate::platform::{Focus, WindowHandle};

pub struct WinFocus;

fn alt_event(flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: flags, ..Default::default() },
        },
    }
}

impl Focus for WinFocus {
    fn foreground(&self) -> WindowHandle {
        WindowHandle(unsafe { GetForegroundWindow() }.0 as isize)
    }

    /// Windows usually refuses `SetForegroundWindow` from a process that does not
    /// own the foreground. Workaround: synthesize an ALT key tap first, which
    /// makes the system treat us as having received input and lifts the lock.
    /// Best effort: failures are ignored.
    fn restore(&self, h: WindowHandle) {
        if h.0 == 0 {
            return;
        }
        let hwnd = HWND(h.0 as *mut _);
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let inputs = [alt_event(KEYBD_EVENT_FLAGS(0)), alt_event(KEYEVENTF_KEYUP)];
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
