use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE,
    SetForegroundWindow, ShowWindow,
};

use crate::platform::{Focus, WindowHandle};

pub struct WinFocus;

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    }
}

fn is_foreground(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd }
}

impl Focus for WinFocus {
    fn foreground(&self) -> WindowHandle {
        WindowHandle(unsafe { GetForegroundWindow() }.0 as isize)
    }

    /// Windows often refuses `SetForegroundWindow` from a background process.
    /// Escalating, least intrusive first; each step stops as soon as the target
    /// is foreground:
    /// 1. nothing to do if it already is foreground;
    /// 2. plain `SetForegroundWindow`;
    /// 3. `AttachThreadInput` to the current foreground thread, then retry;
    /// 4. last resort: Alt down, dummy VK 0xFF down/up, Alt up. The dummy key
    ///    makes the Alt press a chord, so the target's menu bar is not activated
    ///    (a lone Alt tap would swallow the user's next Ctrl+V).
    /// Best effort: failures are ignored.
    fn restore(&self, h: WindowHandle) {
        if h.0 == 0 {
            return;
        }
        let hwnd = HWND(h.0 as *mut _);
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() || is_foreground(hwnd) {
                return;
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd).as_bool() && is_foreground(hwnd) {
                return;
            }

            let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let me = GetCurrentThreadId();
            if fg_thread != 0 && fg_thread != me {
                let attached = AttachThreadInput(me, fg_thread, true).as_bool();
                let _ = SetForegroundWindow(hwnd);
                if attached {
                    let _ = AttachThreadInput(me, fg_thread, false);
                }
                if is_foreground(hwnd) {
                    return;
                }
            }

            let up = KEYEVENTF_KEYUP;
            let dummy = VIRTUAL_KEY(0xFF);
            let inputs = [
                key(VK_MENU, KEYBD_EVENT_FLAGS(0)),
                key(dummy, KEYBD_EVENT_FLAGS(0)),
                key(dummy, up),
                key(VK_MENU, up),
            ];
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
