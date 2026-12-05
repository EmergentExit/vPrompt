//! Foreground window tracking, window info and focus restore on macOS.
//!
//! `WindowHandle` encodes the frontmost app's pid (low 32 bits) and its
//! focused window's CGWindowID (high 32 bits, 0 when unreadable).

use std::time::Duration;

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

use super::{ax, permissions};
use crate::overlay::PasteOutcome;
use crate::platform::{Focus, WindowHandle, WindowInfo};

/// System queries behind the focus/paste logic, replaceable in tests.
pub(crate) trait MacSys {
    fn frontmost_pid(&self) -> Option<u32>;
    fn ax_trusted(&self) -> bool;
    fn secure_input(&self) -> bool;
    fn modifiers_down(&self) -> bool;
    fn post_cmd_key(&self, keycode: u16) -> bool;
    fn sleep(&self, d: Duration);
    /// The app typed keys go to now (None: unknown).
    fn keyboard_pid(&self) -> Option<u32>;
    /// Asks our overlay to stop taking typed keys; it may happen a moment later.
    fn release_keyboard(&self);
    fn own_pid(&self) -> u32;
}

pub(crate) struct RealSys;

/// CoreGraphics / Carbon entry points used for paste and copy.
pub(crate) mod cg {
    use std::ffi::c_void;

    pub type Ref = *mut c_void;
    /// kCGEventSourceStateHIDSystemState
    pub const HID_SYSTEM_STATE: i32 = 1;
    /// kCGHIDEventTap
    pub const HID_EVENT_TAP: u32 = 0;
    pub const FLAG_SHIFT: u64 = 0x0002_0000;
    pub const FLAG_CONTROL: u64 = 0x0004_0000;
    pub const FLAG_ALTERNATE: u64 = 0x0008_0000;
    pub const FLAG_COMMAND: u64 = 0x0010_0000;
    pub const MODIFIER_MASK: u64 = FLAG_SHIFT | FLAG_CONTROL | FLAG_ALTERNATE | FLAG_COMMAND;
    /// kVK_Command
    pub const KEY_COMMAND: u16 = 55;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        pub fn CGEventSourceFlagsState(state: i32) -> u64;
        pub fn CGEventSourceCreate(state: i32) -> Ref;
        pub fn CGEventCreateKeyboardEvent(source: Ref, keycode: u16, key_down: bool) -> Ref;
        pub fn CGEventSetFlags(event: Ref, flags: u64);
        pub fn CGEventPost(tap: u32, event: Ref);
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFRelease(cf: *const c_void);
    }
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        pub fn IsSecureEventInputEnabled() -> u8;
    }

    /// Command/Control/Option/Shift bits currently down (hardware state).
    pub fn modifier_flags() -> u64 {
        unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) & MODIFIER_MASK }
    }

    /// Posts `(keycode, key_down, flags)` events in order. Nothing is posted
    /// when any event cannot be created; returns false then.
    pub fn post_keys(keys: &[(u16, bool, u64)]) -> bool {
        unsafe {
            let src = CGEventSourceCreate(HID_SYSTEM_STATE);
            if src.is_null() {
                return false;
            }
            let events: Vec<Ref> = keys
                .iter()
                .map(|&(k, down, flags)| {
                    let e = CGEventCreateKeyboardEvent(src, k, down);
                    if !e.is_null() {
                        CGEventSetFlags(e, flags);
                    }
                    e
                })
                .collect();
            let ok = events.iter().all(|e| !e.is_null());
            if ok {
                for e in &events {
                    CGEventPost(HID_EVENT_TAP, *e);
                }
            }
            for e in events.into_iter().filter(|e| !e.is_null()) {
                CFRelease(e);
            }
            CFRelease(src);
            ok
        }
    }
}

impl MacSys for RealSys {
    fn frontmost_pid(&self) -> Option<u32> {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        u32::try_from(app.processIdentifier()).ok().filter(|p| *p != 0)
    }
    fn ax_trusted(&self) -> bool {
        permissions::accessibility_trusted()
    }
    fn secure_input(&self) -> bool {
        unsafe { cg::IsSecureEventInputEnabled() != 0 }
    }
    fn modifiers_down(&self) -> bool {
        cg::modifier_flags() != 0
    }
    /// Cmd down, key down, key up, Cmd up.
    fn post_cmd_key(&self, keycode: u16) -> bool {
        use cg::{FLAG_COMMAND, KEY_COMMAND};
        cg::post_keys(&[
            (KEY_COMMAND, true, FLAG_COMMAND),
            (keycode, true, FLAG_COMMAND),
            (keycode, false, FLAG_COMMAND),
            (KEY_COMMAND, false, 0),
        ])
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
    /// The owner of the system-wide focused element.
    fn keyboard_pid(&self) -> Option<u32> {
        if !self.ax_trusted() {
            return None;
        }
        ax::system_focused_element().and_then(|el| ax::pid_of(&el))
    }
    fn release_keyboard(&self) {
        super::window::release_key_panel_soon();
    }
    fn own_pid(&self) -> u32 {
        std::process::id()
    }
}

/// kVK_ANSI_V
pub(crate) const KEY_V: u16 = 9;
/// How long `paste_with` waits for the target to come to the front after `restore`.
const FOREGROUND_WAIT: Duration = Duration::from_millis(300);
/// How long it waits for the user to let go of modifiers (Shift+Enter, the hotkey).
const MODIFIER_WAIT: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);

/// Polls `cond` every `POLL` until it holds or `max` has passed; returns whether it held.
fn wait_until(sys: &dyn MacSys, max: Duration, cond: impl Fn() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    loop {
        if cond() {
            return true;
        }
        if waited >= max {
            return false;
        }
        sys.sleep(POLL);
        waited += POLL;
    }
}

/// Types Cmd+V into `target_pid`, only when it is the frontmost app and the
/// keystroke cannot land anywhere else or turn into another chord.
pub(crate) fn paste_with(sys: &dyn MacSys, target_pid: u32) -> PasteOutcome {
    if target_pid == 0 {
        return PasteOutcome::NotForeground;
    }
    let front = || sys.frontmost_pid() == Some(target_pid);
    if !wait_until(sys, FOREGROUND_WAIT, front) {
        return PasteOutcome::NotForeground;
    }
    if !sys.ax_trusted() {
        return PasteOutcome::NoPermission;
    }
    if sys.secure_input() {
        return PasteOutcome::SecureInput;
    }
    if !wait_until(sys, MODIFIER_WAIT, || !sys.modifiers_down()) {
        return PasteOutcome::KeysHeld;
    }
    // The wait may have let another app come forward. Our own overlay holding
    // the keys counts as not in front: the paste would land in it.
    if !front() || sys.keyboard_pid() == Some(sys.own_pid()) {
        return PasteOutcome::NotForeground;
    }
    if !sys.post_cmd_key(KEY_V) {
        return PasteOutcome::NoPermission;
    }
    PasteOutcome::Pasted
}

/// Whether a plain key can go to `pid` now: it is the frontmost app, our
/// overlay does not hold the keyboard, secure input is off, and the user has
/// let go of every modifier (waits up to `MODIFIER_WAIT`; a held modifier
/// would turn the key into another command).
pub(crate) fn ready_for_keys(pid: u32) -> bool {
    ready_for_keys_with(&RealSys, pid)
}

fn ready_for_keys_with(sys: &dyn MacSys, pid: u32) -> bool {
    sys.ax_trusted()
        && !sys.secure_input()
        && wait_until(sys, MODIFIER_WAIT, || !sys.modifiers_down())
        && sys.frontmost_pid() == Some(pid)
        && sys.keyboard_pid() != Some(sys.own_pid())
}

/// How long `restore` waits for our overlay to hand the keyboard back.
const KEYBOARD_WAIT: Duration = Duration::from_millis(500);

/// The overlay is a non-activating panel: as the key window it takes typed
/// keys without activating vPrompt, while the user's app stays frontmost. Keys
/// posted for that app would land in the overlay, so it gives the keyboard
/// back first. Returns whether the keys go elsewhere now.
fn hand_back_keyboard(sys: &dyn MacSys) -> bool {
    let ours = || sys.keyboard_pid() == Some(sys.own_pid());
    if !ours() {
        return true;
    }
    sys.release_keyboard();
    let back = wait_until(sys, KEYBOARD_WAIT, || !ours());
    if !back {
        crate::logging::warn("restore: the overlay kept the keyboard");
    }
    back
}

/// How long `paste_into` waits for a paste to show in the target field.
const PASTE_SETTLE: Duration = Duration::from_millis(300);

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

/// The bundle identifier of the running app with this pid.
pub(crate) fn bundle_id(pid: u32) -> Option<String> {
    Some(running_app(pid)?.bundleIdentifier()?.to_string())
}

/// The pid of the first running app with this bundle identifier.
#[cfg(any(test, debug_assertions))]
pub(crate) fn pid_of_bundle(bundle: &str) -> Option<u32> {
    let id = objc2_foundation::NSString::from_str(bundle);
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&id);
    apps.iter().next().and_then(|a| u32::try_from(a.processIdentifier()).ok())
}

/// The frontmost app's pid.
pub(crate) fn frontmost_pid() -> Option<u32> {
    RealSys.frontmost_pid()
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

    /// Best effort: take the keyboard back from our overlay, activate the app,
    /// then raise the remembered window.
    fn restore(&self, h: WindowHandle) {
        if h.0 == 0 {
            return;
        }
        hand_back_keyboard(&RealSys);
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

    fn paste_into(&self, h: WindowHandle) -> PasteOutcome {
        if h.0 == 0 {
            return PasteOutcome::NotForeground;
        }
        let before = super::text_field::selection_of(h.pid());
        let out = paste_with(&RealSys, h.pid());
        // The key and AX reach the app on separate paths: wait until the paste
        // has moved the caret, so a field read right after it sees the text.
        if out == PasteOutcome::Pasted && before.is_some() {
            wait_until(&RealSys, PASTE_SETTLE, || super::text_field::selection_of(h.pid()) != before);
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// vPrompt's own pid in the fake.
    pub(crate) const OWN: u32 = 99;

    /// Fake system for tests: a virtual clock advanced by `sleep`, scripted
    /// frontmost pid and modifier state; records posted keys.
    pub(crate) struct FakeSys {
        pub front: Option<u32>,
        pub trusted: bool,
        pub secure: bool,
        /// Modifiers read as down until the clock reaches this.
        pub modifiers_for: Duration,
        pub post_ok: bool,
        pub clock: Cell<Duration>,
        pub posted: RefCell<Vec<u16>>,
        /// The pid typed keys go to (`OWN`: our overlay panel is key).
        pub keyboard: Option<u32>,
        /// After a release request the keys go to `front` this much later; None: never.
        pub hand_back_after: Option<Duration>,
        pub released_at: Cell<Option<Duration>>,
        pub releases: Cell<u32>,
    }
    impl FakeSys {
        pub(crate) fn new() -> Self {
            FakeSys {
                front: Some(1),
                trusted: true,
                secure: false,
                modifiers_for: Duration::ZERO,
                post_ok: true,
                clock: Cell::new(Duration::ZERO),
                posted: RefCell::new(vec![]),
                keyboard: Some(1),
                hand_back_after: Some(Duration::from_millis(30)),
                released_at: Cell::new(None),
                releases: Cell::new(0),
            }
        }
    }
    impl MacSys for FakeSys {
        fn frontmost_pid(&self) -> Option<u32> {
            self.front
        }
        fn ax_trusted(&self) -> bool {
            self.trusted
        }
        fn secure_input(&self) -> bool {
            self.secure
        }
        fn modifiers_down(&self) -> bool {
            self.clock.get() < self.modifiers_for
        }
        fn post_cmd_key(&self, k: u16) -> bool {
            if self.post_ok {
                self.posted.borrow_mut().push(k);
            }
            self.post_ok
        }
        fn sleep(&self, d: Duration) {
            self.clock.set(self.clock.get() + d);
        }
        fn keyboard_pid(&self) -> Option<u32> {
            match (self.released_at.get(), self.hand_back_after) {
                (Some(at), Some(after)) if self.clock.get() >= at + after => self.front,
                _ => self.keyboard,
            }
        }
        fn release_keyboard(&self) {
            self.releases.set(self.releases.get() + 1);
            if self.released_at.get().is_none() {
                self.released_at.set(Some(self.clock.get()));
            }
        }
        fn own_pid(&self) -> u32 {
            OWN
        }
    }

    #[test]
    fn our_overlay_hands_the_keyboard_back() {
        // The overlay panel took the keys at the press; asked once, it lets go.
        let sys = FakeSys { keyboard: Some(OWN), ..FakeSys::new() };
        assert!(hand_back_keyboard(&sys));
        assert_eq!(sys.releases.get(), 1);
        assert_eq!(sys.keyboard_pid(), Some(1));
        assert!(sys.clock.get() < KEYBOARD_WAIT);
    }

    #[test]
    fn the_keyboard_is_left_alone_when_another_app_has_it() {
        let sys = FakeSys::new();
        assert!(hand_back_keyboard(&sys));
        assert_eq!(sys.releases.get(), 0);
        // Unknown holder (the AX query failed): nothing to take back either.
        let sys = FakeSys { keyboard: None, ..FakeSys::new() };
        assert!(hand_back_keyboard(&sys));
        assert_eq!(sys.releases.get(), 0);
        assert_eq!(sys.clock.get(), Duration::ZERO);
    }

    #[test]
    fn an_overlay_that_keeps_the_keyboard_is_given_up_on() {
        let sys = FakeSys { keyboard: Some(OWN), hand_back_after: None, ..FakeSys::new() };
        assert!(!hand_back_keyboard(&sys));
        assert_eq!(sys.releases.get(), 1);
        assert!(sys.clock.get() >= KEYBOARD_WAIT && sys.clock.get() <= KEYBOARD_WAIT + POLL);
    }

    #[test]
    fn keys_never_go_to_our_own_overlay() {
        let sys = FakeSys { keyboard: Some(OWN), hand_back_after: None, ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::NotForeground);
        assert!(sys.posted.borrow().is_empty());
        assert!(!ready_for_keys_with(&sys, 1));
        // The target holds the keys: a plain key may go.
        assert!(ready_for_keys_with(&FakeSys::new(), 1));
        assert!(!ready_for_keys_with(&FakeSys { front: Some(2), ..FakeSys::new() }, 1));
    }

    #[test]
    fn pastes_when_front_and_clear() {
        let sys = FakeSys::new();
        assert_eq!(paste_with(&sys, 1), PasteOutcome::Pasted);
        assert_eq!(*sys.posted.borrow(), vec![9]);
    }

    #[test]
    fn target_gone_reports_not_foreground() {
        let sys = FakeSys { front: Some(2), ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::NotForeground);
        assert!(sys.posted.borrow().is_empty());
        // It waited for the target before giving up.
        assert!(sys.clock.get() >= Duration::from_millis(300));
        let sys = FakeSys { front: None, ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::NotForeground);
        assert_eq!(paste_with(&FakeSys::new(), 0), PasteOutcome::NotForeground);
    }

    #[test]
    fn paste_without_permission_reports_no_permission() {
        let sys = FakeSys { trusted: false, ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::NoPermission);
        assert!(sys.posted.borrow().is_empty());
        // Event creation failed: also "no permission".
        let sys = FakeSys { post_ok: false, ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::NoPermission);
    }

    #[test]
    fn secure_input_blocks_paste() {
        let sys = FakeSys { secure: true, ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::SecureInput);
        assert!(sys.posted.borrow().is_empty());
    }

    #[test]
    fn held_modifiers_report_keys_held() {
        let sys = FakeSys { modifiers_for: Duration::from_millis(600), ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::KeysHeld);
        assert!(sys.posted.borrow().is_empty());
    }

    #[test]
    fn modifiers_released_in_time_still_paste() {
        let sys = FakeSys { modifiers_for: Duration::from_millis(200), ..FakeSys::new() };
        assert_eq!(paste_with(&sys, 1), PasteOutcome::Pasted);
        assert_eq!(*sys.posted.borrow(), vec![9]);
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
        let sys = FakeSys { trusted: false, ..FakeSys::new() };
        let i = info_with(&sys).unwrap();
        assert_eq!(i.process, "TextEdit");
        assert_eq!(i.title, "");
        let sys = FakeSys::new();
        assert_eq!(info_with(&sys).unwrap().title, "Doc");
    }

    #[test]
    fn zero_handle_has_no_info() {
        assert_eq!(MacFocus.window_info(WindowHandle(0)), None);
        assert_eq!(info_from(None, Some("x".into())), None);
    }

    /// Live: the process name `window_info` reports for each terminal that is
    /// running, and whether the insert-first check treats it as a terminal.
    /// cargo test -p vprompt --lib live_terminal_process_names -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_terminal_process_names() {
        let bundles = [
            "com.apple.Terminal", "com.googlecode.iterm2", "dev.warp.Warp-Stable", "com.github.wez.wezterm",
            "org.alacritty", "net.kovidgoyal.kitty", "com.mitchellh.ghostty", "co.zeit.hyper", "org.tabby",
        ];
        for b in bundles {
            match pid_of_bundle(b) {
                Some(pid) => {
                    let name = process_name(pid);
                    let terminal = name.as_deref().is_some_and(vprompt_core::template::detect::is_terminal_process);
                    println!("{b}: process={name:?} terminal={terminal}");
                }
                None => println!("{b}: not running"),
            }
        }
    }
}
