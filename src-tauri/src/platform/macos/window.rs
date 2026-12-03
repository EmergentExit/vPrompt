//! Overlay window behaviour: shown on every Space and above full-screen apps,
//! takes key focus for the picker, and hides the app again once no window is
//! left so the app the user came from stays active.
//!
//! The overlay is turned into a non-activating NSPanel on its first show. Only
//! such a panel can become the key window without activating vPrompt: an
//! accessory app that activates itself while the user is in another app's
//! full-screen Space is refused by macOS (and its window stays on the desktop
//! Space), so the picker would be invisible or deaf to Space / Esc there.
//!
//! Everything here touches NSWindow / NSApplication and must run on the main
//! thread; callers post it with `run_on_main_thread`. Each function returns
//! early (does nothing) when it is not on the main thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, sel, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask};

/// Collection behaviour of the overlay: joins every Space, may sit above a
/// full-screen window, and does not move with Mission Control.
pub fn overlay_collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
}

/// A screen in Cocoa global coordinates (points, bottom-left origin, y up):
/// its whole frame and the part not covered by the menu bar and Dock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    /// (x, y, width, height).
    pub frame: (f64, f64, f64, f64),
    pub visible: (f64, f64, f64, f64),
}

/// Bottom-left origin (Cocoa) that puts a `win` (width, height) window at the
/// bottom center of the visible area of the screen under `mouse`, `margin`
/// above its bottom edge. The first screen (the main one) when the mouse is on
/// none; None without screens. Everything is in points, so screens with
/// different scale factors need no conversion.
pub fn overlay_origin(mouse: (f64, f64), screens: &[ScreenRect], win: (f64, f64), margin: f64) -> Option<(f64, f64)> {
    let contains = |s: &&ScreenRect| {
        let (x, y, w, h) = s.frame;
        mouse.0 >= x && mouse.0 <= x + w && mouse.1 >= y && mouse.1 <= y + h
    };
    let s = screens.iter().find(contains).or_else(|| screens.first())?;
    let (vx, vy, vw, _) = s.visible;
    Some((vx + (vw - win.0) / 2.0, vy + margin))
}

/// The screens as Cocoa reports them (main thread).
fn screens(mtm: MainThreadMarker) -> Vec<ScreenRect> {
    let rect = |r: objc2_foundation::NSRect| (r.origin.x, r.origin.y, r.size.width, r.size.height);
    objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .map(|s| ScreenRect { frame: rect(s.frame()), visible: rect(s.visibleFrame()) })
        .collect()
}

/// Moves the overlay (`size` in points) to the bottom center of the screen
/// under the mouse (main thread). Done here in Cocoa points rather than with
/// tauri's monitor API: on macOS its cursor position is scaled by the main
/// screen's factor while monitor bounds are in points, and a physical window
/// position is converted with the scale of the screen the window is on now,
/// so with a Retina screen and a second display the overlay landed on the
/// main screen.
fn place_overlay(ns: &NSWindow, mtm: MainThreadMarker, size: (f64, f64), margin: f64) {
    let mouse = objc2_app_kit::NSEvent::mouseLocation();
    if let Some((x, y)) = overlay_origin((mouse.x, mouse.y), &screens(mtm), size, margin) {
        // Size and origin together: tauri's `set_size` runs later on the main queue and
        // grows the window downwards, off the screen. The overlay has no title bar.
        let size = objc2_foundation::NSSize::new(size.0, size.1);
        ns.setFrame_display(objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(x, y), size), true);
    }
}

fn ns_window<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) -> Option<&NSWindow> {
    let p = w.ns_window().ok()?;
    // SAFETY: tauri returns the window's live NSWindow; `w` keeps it alive for
    // the borrow, and we only use it on the main thread.
    (!p.is_null()).then(|| unsafe { &*p.cast::<NSWindow>() })
}

/// Whether the overlay panel may become key: the `focus` of the latest show
/// (listening keeps the user's window key, the picker takes it).
static PANEL_FOCUSABLE: AtomicBool = AtomicBool::new(true);
static PANEL_FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);

const PANEL_CLASS_NAME: &std::ffi::CStr = c"VPromptOverlayPanel";

extern "C-unwind" fn panel_can_become_key(_: &AnyObject, _: Sel) -> Bool {
    Bool::new(PANEL_FOCUSABLE.load(Ordering::Relaxed))
}

extern "C-unwind" fn panel_can_become_main(_: &AnyObject, _: Sel) -> Bool {
    Bool::NO
}

/// NSPanel subclass the overlay is turned into. It carries one pointer-sized
/// ivar so its instances have the size of tao's window class (NSWindow plus
/// its focusable flag), whose ivar keeps its offset and stays readable by tao.
fn overlay_panel_class() -> &'static AnyClass {
    static CLS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLS.get_or_init(|| match ClassBuilder::new(PANEL_CLASS_NAME, class!(NSPanel)) {
        Some(mut b) => {
            b.add_ivar::<usize>(c"vpromptTaoState");
            // SAFETY: both methods take no arguments and return BOOL, matching
            // the NSWindow selectors they override.
            unsafe {
                b.add_method(sel!(canBecomeKeyWindow), panel_can_become_key as extern "C-unwind" fn(_, _) -> _);
                b.add_method(sel!(canBecomeMainWindow), panel_can_become_main as extern "C-unwind" fn(_, _) -> _);
            }
            b.register()
        }
        None => AnyClass::get(PANEL_CLASS_NAME).expect("registered panel class"),
    })
}

/// `class` is the panel class or a subclass of it (e.g. its KVO subclass).
fn is_panel_class(class: &AnyClass, panel: &AnyClass) -> bool {
    std::iter::successors(Some(class), |c| c.superclass()).any(|c| std::ptr::eq(c, panel))
}

/// Methods a KVO subclass of the window may override for the swap to stay
/// safe. Swapping it out only loses the automatic KVO notification of
/// `setContentView:`, which tauri calls once while building the window; AppKit
/// posts the window's other observed keys (`contentLayoutRect`, ...) by hand,
/// and those still reach their observers.
const KVO_OVERRIDES_OK: &[&str] = &["setContentView:", "class", "dealloc", "_isKVOA"];

/// Whether a KVO subclass that overrides `methods` can be replaced by the panel.
fn kvo_overrides_are_safe<S: AsRef<str>>(methods: &[S]) -> bool {
    methods.iter().all(|m| KVO_OVERRIDES_OK.contains(&m.as_ref()))
}

/// A window of class `current` can be turned into the panel class when it is a
/// direct NSWindow subclass (tao's), possibly behind the KVO subclass Foundation
/// puts in front of observed objects, with the panel's instance size: then the
/// panel's memory layout matches it exactly.
fn panel_swap_is_safe(current: &AnyClass, panel: &AnyClass) -> bool {
    let window_class = if current.name().to_bytes().starts_with(b"NSKVONotifying_") {
        let methods: Vec<String> =
            current.instance_methods().iter().map(|m| m.name().name().to_string_lossy().into_owned()).collect();
        match current.superclass() {
            Some(c) if kvo_overrides_are_safe(&methods) => c,
            _ => return false,
        }
    } else {
        current
    };
    window_class.superclass().is_some_and(|s| std::ptr::eq(s, class!(NSWindow)))
        && current.instance_size() == panel.instance_size()
}

/// Turns the overlay into a non-activating panel (once; main thread). Returns
/// whether it is one; when the layout does not match it stays a plain window.
fn ensure_panel(ns: &NSWindow) -> bool {
    let panel = overlay_panel_class();
    let obj: &AnyObject = ns.as_ref();
    let current = obj.class();
    // Already converted (Foundation may have put a KVO subclass in front since).
    if is_panel_class(current, panel) {
        return true;
    }
    if !panel_swap_is_safe(current, panel) {
        if !PANEL_FAILURE_LOGGED.swap(true, Ordering::Relaxed) {
            crate::logging::warn(&format!(
                "overlay: stays a plain window ({} is {} bytes, panel {}); it may not show over full-screen apps",
                current.name().to_string_lossy(),
                current.instance_size(),
                panel.instance_size()
            ));
        }
        return false;
    }
    // SAFETY: checked above that the window is tao's direct NSWindow subclass
    // (or its KVO subclass) with the panel's instance size; NSPanel adds no
    // ivars and our padding ivar covers tao's, so every ivar keeps its offset.
    unsafe { AnyObject::set_class(obj, panel) };
    ns.setStyleMask(ns.styleMask() | NSWindowStyleMask::NonactivatingPanel);
    // Panels hide themselves when their app deactivates; the controller decides.
    ns.setHidesOnDeactivate(false);
    crate::logging::info("overlay: non-activating panel");
    true
}

/// Shows the overlay (main thread) at the bottom center of the screen under
/// the mouse (`size` in points, `margin` above the bottom). With `focus`, the
/// overlay becomes the key window so it receives Space / Esc, without taking
/// activation from the app the user is in (which also keeps a full-screen
/// app's Space on screen).
pub fn show_overlay<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, focus: bool, size: (f64, f64), margin: f64) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    // `hide_app_if_idle` may have hidden us; a hidden app's windows stay invisible.
    if app.isHidden() {
        app.unhideWithoutActivation();
    }
    PANEL_FOCUSABLE.store(focus, Ordering::Relaxed);
    let panel = ns_window(w).is_some_and(|ns| {
        let panel = ensure_panel(ns);
        // Idempotent; re-applied on every show so nothing can reset it.
        ns.setCollectionBehavior(overlay_collection_behavior());
        ns.setLevel(NSFloatingWindowLevel);
        place_overlay(ns, mtm, size, margin);
        panel
    });
    let _ = w.show();
    if !focus {
        return;
    }
    match ns_window(w) {
        Some(ns) if panel => ns.makeKeyAndOrderFront(None),
        _ => {
            // Fallback for a plain window: it can only become key in an active app.
            activate(&app);
            let _ = w.set_focus();
        }
    }
}

fn activate(app: &NSApplication) {
    if objc2::available!(macos = 14.0) {
        app.activate();
    } else {
        #[allow(deprecated)] // the only way on macOS 13
        app.activateIgnoringOtherApps(true);
    }
}

/// Unhides the app after `hide_app_if_idle` and activates it (main thread),
/// before showing Settings. Settings is always opened by the user (menu bar,
/// second launch), so taking activation is expected.
pub fn unhide_and_activate_app() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    if app.isHidden() {
        app.unhideWithoutActivation();
    }
    activate(&app);
}

/// After the overlay was hidden (main thread): when no vPrompt window is
/// visible any more, hide the app so it does not stay active with nothing on
/// screen and the previous app gets activation back.
pub fn hide_app_if_idle<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    let Some(mtm) = MainThreadMarker::new() else { return };
    let windows = app.webview_windows();
    let visible: Vec<&str> = windows
        .iter()
        .filter(|(_, w)| w.is_visible().unwrap_or(false))
        .map(|(label, _)| label.as_str())
        .collect();
    if crate::overlay::should_hide_app(&visible) {
        NSApplication::sharedApplication(mtm).hide(None);
    }
}

/// State of a window and the app, for the live probe (main thread).
#[cfg(debug_assertions)]
#[derive(Debug, Default, Clone, Copy)]
pub struct ProbeState {
    pub visible: bool,
    pub key: bool,
    pub app_active: bool,
    pub app_hidden: bool,
    /// On the Space the user is looking at (e.g. a full-screen app's Space).
    pub on_active_space: bool,
    /// Some part of the window is actually visible (not covered / off-screen).
    pub occlusion_visible: bool,
    pub level: isize,
    pub behavior: usize,
    /// The window's screen is the one under the mouse.
    pub on_mouse_screen: bool,
    /// Actual frame (x, y, width, height), points.
    pub frame: (f64, f64, f64, f64),
    /// Window server number (`screencapture -l`).
    pub number: isize,
    /// Where `overlay_origin` puts a window of this size now.
    pub expected_origin: Option<(f64, f64)>,
}

#[cfg(debug_assertions)]
pub fn probe_state<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) -> Option<ProbeState> {
    let mtm = MainThreadMarker::new()?;
    let ns = ns_window(w)?;
    let app = NSApplication::sharedApplication(mtm);
    Some(ProbeState {
        visible: ns.isVisible(),
        key: ns.isKeyWindow(),
        app_active: app.isActive(),
        app_hidden: app.isHidden(),
        on_active_space: ns.isOnActiveSpace(),
        occlusion_visible: ns.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible),
        level: ns.level(),
        behavior: ns.collectionBehavior().bits(),
        number: ns.windowNumber(),
        frame: {
            let f = ns.frame();
            (f.origin.x, f.origin.y, f.size.width, f.size.height)
        },
        expected_origin: {
            let (m, f) = (objc2_app_kit::NSEvent::mouseLocation(), ns.frame());
            overlay_origin((m.x, m.y), &screens(mtm), (f.size.width, f.size.height), crate::overlay::BOTTOM_MARGIN)
        },
        on_mouse_screen: {
            let m = objc2_app_kit::NSEvent::mouseLocation();
            let under = screens(mtm).into_iter().find(|s| {
                let (x, y, w, h) = s.frame;
                m.x >= x && m.x <= x + w && m.y >= y && m.y <= y + h
            });
            let f = ns.screen().map(|s| s.frame());
            matches!((under, f), (Some(u), Some(f)) if u.frame == (f.origin.x, f.origin.y, f.size.width, f.size.height))
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_joins_all_spaces_and_full_screen() {
        let b = overlay_collection_behavior();
        assert!(b.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(b.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
        assert!(b.contains(NSWindowCollectionBehavior::Stationary));
        assert!(!b.contains(NSWindowCollectionBehavior::MoveToActiveSpace), "exclusive with CanJoinAllSpaces");
    }

    // Built-in Retina screen (main, 1440x900 points, menu bar 25 pt) and an
    // external screen to its right; Cocoa coordinates (bottom-left origin).
    fn two_screens() -> Vec<ScreenRect> {
        vec![
            ScreenRect { frame: (0.0, 0.0, 1440.0, 900.0), visible: (0.0, 0.0, 1440.0, 875.0) },
            ScreenRect { frame: (1440.0, -180.0, 1920.0, 1080.0), visible: (1440.0, -180.0, 1920.0, 1055.0) },
        ]
    }

    #[test]
    fn overlay_goes_to_the_screen_under_the_mouse() {
        let s = two_screens();
        // Mouse on the external screen: bottom center of that screen.
        assert_eq!(overlay_origin((2000.0, 300.0), &s, (640.0, 300.0), 48.0), Some((2080.0, -132.0)));
        // Mouse on the built-in screen.
        assert_eq!(overlay_origin((700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((400.0, 48.0)));
    }

    #[test]
    fn overlay_falls_back_to_the_main_screen() {
        let s = two_screens();
        // Mouse outside every screen (between rounding edges): the first (main) screen.
        assert_eq!(overlay_origin((-50.0, 400.0), &s, (640.0, 300.0), 48.0), Some((400.0, 48.0)));
        assert_eq!(overlay_origin((10.0, 10.0), &[], (640.0, 300.0), 48.0), None);
    }

    #[test]
    fn overlay_on_a_screen_left_of_and_below_the_main_one() {
        let s = vec![
            ScreenRect { frame: (0.0, 0.0, 1440.0, 900.0), visible: (0.0, 0.0, 1440.0, 875.0) },
            ScreenRect { frame: (-2560.0, -1440.0, 2560.0, 1440.0), visible: (-2560.0, -1440.0, 2560.0, 1415.0) },
        ];
        assert_eq!(overlay_origin((-100.0, -1.0), &s, (760.0, 560.0), 48.0), Some((-1660.0, -1392.0)));
    }

    #[test]
    fn overlay_panel_is_an_nspanel_with_room_for_taos_ivar() {
        let panel = overlay_panel_class();
        assert!(std::ptr::eq(panel.superclass().unwrap(), class!(NSPanel)));
        assert_eq!(class!(NSPanel).instance_size(), class!(NSWindow).instance_size(), "NSPanel adds no ivars");
        assert_eq!(panel.instance_size(), class!(NSWindow).instance_size() + std::mem::size_of::<usize>());
        assert!(panel.instance_method(sel!(canBecomeKeyWindow)).is_some());
        // Registering is idempotent.
        assert!(std::ptr::eq(panel, overlay_panel_class()));
    }

    fn test_window_class(name: &std::ffi::CStr, padded: bool) -> &'static AnyClass {
        if let Some(c) = AnyClass::get(name) {
            return c;
        }
        let mut b = ClassBuilder::new(name, class!(NSWindow)).unwrap();
        if padded {
            b.add_ivar::<usize>(c"pad");
        }
        b.register()
    }

    #[test]
    fn panel_swap_needs_a_direct_nswindow_subclass_of_the_same_size() {
        let panel = overlay_panel_class();
        // Like tao's window: direct NSWindow subclass with one pointer ivar.
        assert!(panel_swap_is_safe(test_window_class(c"VPromptTestTaoLike", true), panel));
        // Wrong size.
        assert!(!panel_swap_is_safe(test_window_class(c"VPromptTestUnpadded", false), panel));
        // Not a direct NSWindow subclass.
        assert!(!panel_swap_is_safe(class!(NSWindow), panel));
        assert!(!panel_swap_is_safe(panel, panel));
    }

    #[test]
    fn a_converted_window_is_recognised_behind_a_kvo_subclass() {
        let panel = overlay_panel_class();
        let kvo_like = match AnyClass::get(c"VPromptTestPanelKvo") {
            Some(c) => c,
            None => ClassBuilder::new(c"VPromptTestPanelKvo", panel).unwrap().register(),
        };
        assert!(is_panel_class(panel, panel));
        assert!(is_panel_class(kvo_like, panel));
        assert!(!is_panel_class(class!(NSWindow), panel));
        assert!(!is_panel_class(class!(NSPanel), panel));
    }

    #[test]
    fn only_harmless_kvo_overrides_allow_the_swap() {
        // What Foundation's KVO subclass of the overlay overrides (seen live).
        assert!(kvo_overrides_are_safe(&["setContentView:", "class", "dealloc", "_isKVOA"]));
        // A setter whose automatic notification would be lost.
        assert!(!kvo_overrides_are_safe(&["class", "setFrame:display:"]));
    }
}
