use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, SW_RESTORE,
    SetForegroundWindow, ShowWindow,
};

use crate::overlay::PasteOutcome;
use crate::platform::windows::clipboard_store::{MODIFIERS, down};
use crate::platform::{Focus, WindowHandle, WindowInfo};

pub struct WinFocus;

/// How long `paste_into` waits for the target to come to the front after `restore`.
const FOREGROUND_WAIT: Duration = Duration::from_millis(300);
/// How long it waits for the user's Ctrl/Shift/Alt/Win to be up before typing Ctrl+V.
const MODIFIER_WAIT: Duration = Duration::from_millis(500);

/// True when the token of `h` (a process handle) is elevated; None when it cannot be read.
fn token_elevated(h: HANDLE) -> Option<bool> {
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(h, TOKEN_QUERY, &mut tok).ok()?;
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            Some(&mut info as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(tok);
        ok.ok()?;
        Some(info.TokenIsElevated != 0)
    }
}

/// True when the window's process is elevated and ours is not (UIPI would drop
/// our synthetic input). A token we are not allowed to read while we are not
/// elevated counts as elevated: that is what an elevated process looks like
/// from a medium-integrity one.
fn elevated_above_us(hwnd: HWND) -> bool {
    unsafe {
        let me = token_elevated(GetCurrentProcess());
        if me != Some(false) {
            return false; // we are elevated (or cannot tell): nothing is above us
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
        let target = token_elevated(h);
        let _ = CloseHandle(h);
        target.unwrap_or(true)
    }
}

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

    fn paste_into(&self, h: WindowHandle) -> PasteOutcome {
        if h.0 == 0 {
            return PasteOutcome::NotForeground;
        }
        let hwnd = HWND(h.0 as *mut _);
        let t = Instant::now();
        while !is_foreground(hwnd) {
            if t.elapsed() >= FOREGROUND_WAIT || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return PasteOutcome::NotForeground;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if elevated_above_us(hwnd) {
            return PasteOutcome::Elevated;
        }
        // The user may still hold the modifiers of Shift+Enter / the hotkey: wait,
        // so the target sees a plain Ctrl+V. Still held after that: Ctrl+V would
        // become another chord (Ctrl+Shift+V, Win+Ctrl+V), so nothing is typed.
        let t = Instant::now();
        while MODIFIERS.iter().any(|m| down(*m)) && t.elapsed() < MODIFIER_WAIT {
            std::thread::sleep(Duration::from_millis(10));
        }
        if MODIFIERS.iter().any(|m| down(*m)) {
            return PasteOutcome::KeysHeld;
        }
        if !is_foreground(hwnd) {
            return PasteOutcome::NotForeground;
        }
        let v = VIRTUAL_KEY(0x56);
        let none = KEYBD_EVENT_FLAGS(0);
        let inputs = [key(VK_CONTROL, none), key(v, none), key(v, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            // UIPI (an elevated target we could not identify) or input blocked.
            return PasteOutcome::Elevated;
        }
        PasteOutcome::Pasted
    }
}
