use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE,
    SetForegroundWindow, ShowWindow,
};

use crate::platform::{Focus, WindowHandle, WindowInfo};

pub struct WinFocus;

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    }
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

/// File name of the process owning `hwnd` (e.g. `chrome.exe`).
fn process_name(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }
}

fn is_foreground(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd }
}

impl Focus for WinFocus {
    fn foreground(&self) -> WindowHandle {
        WindowHandle(unsafe { GetForegroundWindow() }.0 as isize)
    }

    fn window_info(&self, h: WindowHandle) -> Option<WindowInfo> {
        if h.0 == 0 {
            return None;
        }
        let hwnd = HWND(h.0 as *mut _);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return None;
        }
        Some(WindowInfo { process: process_name(hwnd).unwrap_or_default(), title: window_title(hwnd) })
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
