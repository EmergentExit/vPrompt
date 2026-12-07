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

use crate::overlay::OverlayKind;
use crate::platform::{Anchor, ScreenRect};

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
pub struct CocoaScreen {
    /// (x, y, width, height).
    pub frame: (f64, f64, f64, f64),
    pub visible: (f64, f64, f64, f64),
}

/// A Cocoa rect (x, y, width, height) in the top-left system that AX uses:
/// points, origin at the top-left of the main screen (the first one, whose
/// height is `primary_h`), y down. Rounded to whole points.
pub fn to_top_left(r: (f64, f64, f64, f64), primary_h: f64) -> ScreenRect {
    let (x, y, w, h) = r;
    ScreenRect {
        x: x.round() as i32,
        y: (primary_h - (y + h)).round() as i32,
        w: w.round().max(0.0) as u32,
        h: h.round().max(0.0) as u32,
    }
}

/// The Cocoa origin (bottom-left corner) of a window `win_h` high whose
/// top-left corner is `pos` in the top-left system.
pub fn to_cocoa_origin(pos: (i32, i32), win_h: f64, primary_h: f64) -> (f64, f64) {
    (f64::from(pos.0), primary_h - f64::from(pos.1) - win_h)
}

/// Bottom-left origin (Cocoa) for a `win` (width, height) overlay, by the
/// shared rules (`overlay::choose_position`): next to `anchor`, else at the
/// `remembered` drag position while it is on a screen, else at the bottom
/// center of the visible area of the screen under `mouse` (Cocoa point), or
/// the main screen, `margin` above its bottom edge. None without screens.
///
/// One unit throughout: points, in the top-left system that AX coordinates
/// (anchor) and the stored position use; the result is converted to Cocoa's
/// bottom-left system once. Screens with different scale factors need no
/// conversion. An anchor off every screen (a caret scrolled out of sight) is
/// ignored, and the anchor's own screen gives the visible area it must fit in.
pub fn overlay_origin(
    anchor: Option<Anchor>,
    remembered: Option<(i32, i32)>,
    mouse: (f64, f64),
    screens: &[CocoaScreen],
    win: (f64, f64),
    margin: f64,
) -> Option<(f64, f64)> {
    let primary_h = screens.first()?.frame.3;
    let frames: Vec<ScreenRect> = screens.iter().map(|s| to_top_left(s.frame, primary_h)).collect();
    let screen_at = |p: (i32, i32)| frames.iter().position(|f| f.contains(p.0, p.1));
    let anchor = anchor.filter(|a| screen_at((a.left(), a.top())).is_some());
    let mouse = (mouse.0.floor() as i32, (primary_h - mouse.1).floor() as i32);
    let i = anchor.and_then(|a| screen_at((a.left(), a.top()))).or_else(|| screen_at(mouse)).unwrap_or(0);
    let work = to_top_left(screens[i].visible, primary_h);
    let anchor = match anchor {
        Some(Anchor::Field(f)) if !crate::platform::field_is_useful(f, work) => None,
        other => other,
    };
    let size = (win.0.round() as u32, win.1.round() as u32);
    let pos = crate::overlay::choose_position(anchor, remembered, &frames, work, size, margin.round() as i32);
    Some(to_cocoa_origin(pos, win.1, primary_h))
}

/// tao reports the overlay's position on macOS as its top-left corner in
/// points (from the main screen's top) times the scale factor of the screen it
/// is on. Back to points, the unit `overlay_origin` places in, so a position
/// stored on a Retina screen is not off by a factor of 2.
pub fn points_from_physical(p: (i32, i32), scale: f64) -> (i32, i32) {
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    ((f64::from(p.0) / s).round() as i32, (f64::from(p.1) / s).round() as i32)
}

/// Which overlay a show is for, by its size: each kind remembers its own position.
pub fn kind_of_size(size: (f64, f64)) -> OverlayKind {
    if size == crate::overlay::REPLY_SIZE { OverlayKind::Reply } else { OverlayKind::Dictation }
}

/// The screens as Cocoa reports them (main thread).
fn screens(mtm: MainThreadMarker) -> Vec<CocoaScreen> {
    let rect = |r: objc2_foundation::NSRect| (r.origin.x, r.origin.y, r.size.width, r.size.height);
    objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .map(|s| CocoaScreen { frame: rect(s.frame()), visible: rect(s.visibleFrame()) })
        .collect()
}

/// Where the latest placement put the overlay (Cocoa origin), for the live probe.
#[cfg(debug_assertions)]
static LAST_ORIGIN: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);

/// Moves the overlay (`size` in points) next to `anchor`, else to the
/// remembered position, else to the bottom center of the screen under the
/// mouse (main thread). Done here in points rather than with tauri's monitor
/// API: on macOS its cursor position is scaled by the main screen's factor
/// while monitor bounds are in points, and a physical window position is
/// converted with the scale of the screen the window is on now, so with a
/// Retina screen and a second display the overlay landed on the main screen.
fn place_overlay(
    ns: &NSWindow,
    mtm: MainThreadMarker,
    size: (f64, f64),
    margin: f64,
    anchor: Option<Anchor>,
    remembered: Option<(i32, i32)>,
) {
    let mouse = objc2_app_kit::NSEvent::mouseLocation();
    if let Some((x, y)) = overlay_origin(anchor, remembered, (mouse.x, mouse.y), &screens(mtm), size, margin) {
        #[cfg(debug_assertions)]
        {
            *LAST_ORIGIN.lock().unwrap_or_else(|e| e.into_inner()) = Some((x, y));
        }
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

/// Shows the overlay (main thread) next to `anchor`, else at `remembered`,
/// else at the bottom center of the screen under the mouse (`size` in points,
/// `margin` above the bottom; anchor and remembered position in the top-left
/// system, see `overlay_origin`). With `focus`, the overlay becomes the key
/// window so it receives Space / Esc, without taking activation from the app
/// the user is in (which also keeps a full-screen app's Space on screen).
pub fn show_overlay<R: tauri::Runtime>(
    w: &tauri::WebviewWindow<R>,
    focus: bool,
    size: (f64, f64),
    margin: f64,
    anchor: Option<Anchor>,
    remembered: Option<(i32, i32)>,
) {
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
        place_overlay(ns, mtm, size, margin, anchor, remembered);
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

/// Hands the keyboard back to the app the user is in (main thread). The key
/// overlay panel takes typed keys without activating vPrompt, so keys posted
/// for that app would land in it. Ordering the panel out and straight back in
/// keeps it on screen and above, but no longer key; the next `show_overlay`
/// with focus makes it key again. Does nothing when the overlay is not key.
pub fn release_key_panel() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let panel_class = overlay_panel_class();
    for w in NSApplication::sharedApplication(mtm).windows().iter() {
        let obj: &AnyObject = w.as_ref();
        if !w.isKeyWindow() || !is_panel_class(obj.class(), panel_class) {
            continue;
        }
        // Not key while it comes back in front.
        let focusable = PANEL_FOCUSABLE.swap(false, Ordering::Relaxed);
        w.orderOut(None);
        w.orderFrontRegardless();
        PANEL_FOCUSABLE.store(focusable, Ordering::Relaxed);
        crate::logging::info("overlay: handed the keyboard back");
    }
}

/// `release_key_panel` from any thread: now when on the main thread, else
/// queued to it (never waits for it, so a busy main thread cannot block the caller).
pub fn release_key_panel_soon() {
    if MainThreadMarker::new().is_some() {
        release_key_panel();
    } else {
        dispatch2::DispatchQueue::main().exec_async(release_key_panel);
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
    /// Where the latest placement put the overlay (Cocoa origin).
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
        expected_origin: *LAST_ORIGIN.lock().unwrap_or_else(|e| e.into_inner()),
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
    fn two_screens() -> Vec<CocoaScreen> {
        vec![
            CocoaScreen { frame: (0.0, 0.0, 1440.0, 900.0), visible: (0.0, 0.0, 1440.0, 875.0) },
            CocoaScreen { frame: (1440.0, -180.0, 1920.0, 1080.0), visible: (1440.0, -180.0, 1920.0, 1055.0) },
        ]
    }

    /// Default placement: no anchor, nothing remembered.
    fn default_at(mouse: (f64, f64), s: &[CocoaScreen], win: (f64, f64)) -> Option<(f64, f64)> {
        overlay_origin(None, None, mouse, s, win, 48.0)
    }

    #[test]
    fn overlay_goes_to_the_screen_under_the_mouse() {
        let s = two_screens();
        // Mouse on the external screen: bottom center of that screen.
        assert_eq!(default_at((2000.0, 300.0), &s, (640.0, 300.0)), Some((2080.0, -132.0)));
        // Mouse on the built-in screen.
        assert_eq!(default_at((700.0, 400.0), &s, (640.0, 300.0)), Some((400.0, 48.0)));
    }

    #[test]
    fn overlay_falls_back_to_the_main_screen() {
        let s = two_screens();
        // Mouse outside every screen (between rounding edges): the first (main) screen.
        assert_eq!(default_at((-50.0, 400.0), &s, (640.0, 300.0)), Some((400.0, 48.0)));
        assert_eq!(default_at((10.0, 10.0), &[], (640.0, 300.0)), None);
    }

    #[test]
    fn overlay_on_a_screen_left_of_and_below_the_main_one() {
        let s = vec![
            CocoaScreen { frame: (0.0, 0.0, 1440.0, 900.0), visible: (0.0, 0.0, 1440.0, 875.0) },
            CocoaScreen { frame: (-2560.0, -1440.0, 2560.0, 1440.0), visible: (-2560.0, -1440.0, 2560.0, 1415.0) },
        ];
        assert_eq!(default_at((-100.0, -1.0), &s, (760.0, 560.0)), Some((-1660.0, -1392.0)));
    }

    #[test]
    fn cocoa_rects_flip_to_the_top_left_system() {
        // The main screen: its visible part starts below the 25 pt menu bar.
        assert_eq!(to_top_left((0.0, 0.0, 1440.0, 875.0), 900.0), ScreenRect { x: 0, y: 25, w: 1440, h: 875 });
        // The external screen right of it, 180 pt lower.
        assert_eq!(to_top_left((1440.0, -180.0, 1920.0, 1080.0), 900.0), ScreenRect { x: 1440, y: 0, w: 1920, h: 1080 });
        // A screen above the main one has negative y.
        assert_eq!(to_top_left((0.0, 900.0, 1920.0, 1080.0), 900.0), ScreenRect { x: 0, y: -1080, w: 1920, h: 1080 });
        // And back: a 300 pt window with its top-left 25 pt below the main screen's top.
        assert_eq!(to_cocoa_origin((400, 25), 300.0, 900.0), (400.0, 575.0));
        assert_eq!(to_cocoa_origin((1500, 1000), 300.0, 900.0), (1500.0, -400.0));
    }

    #[test]
    fn overlay_goes_below_the_caret_or_above_it_near_the_bottom() {
        let s = two_screens();
        let caret = |x, y| Some(Anchor::Caret { x, y, h: 17 });
        // Below: top at caret bottom + 8 (400 + 17 + 8 = 425), left edge at the caret.
        assert_eq!(overlay_origin(caret(300, 400), None, (0.0, 0.0), &s, (640.0, 300.0), 48.0), Some((300.0, 900.0 - 425.0 - 300.0)));
        // Near the bottom of the visible area (it ends at 900): above, 8 pt over the caret.
        assert_eq!(overlay_origin(caret(300, 800), None, (0.0, 0.0), &s, (640.0, 300.0), 48.0), Some((300.0, 900.0 - 492.0 - 300.0)));
        // Close to the right edge: kept 8 pt inside the screen.
        assert_eq!(overlay_origin(caret(1400, 400), None, (0.0, 0.0), &s, (640.0, 300.0), 48.0), Some((792.0, 175.0)));
    }

    #[test]
    fn the_anchors_screen_wins_over_the_mouses() {
        let s = two_screens();
        // Caret on the external screen (top-left system x >= 1440), mouse on the built-in one.
        let a = Some(Anchor::Caret { x: 2000, y: 100, h: 20 });
        assert_eq!(overlay_origin(a, None, (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((2000.0, 900.0 - 128.0 - 300.0)));
    }

    #[test]
    fn a_field_anchors_only_when_clearly_smaller_than_the_screen() {
        let s = two_screens();
        let small = Some(Anchor::Field(ScreenRect { x: 100, y: 500, w: 600, h: 40 }));
        assert_eq!(overlay_origin(small, None, (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((100.0, 900.0 - 548.0 - 300.0)));
        // An editor filling the screen: the remembered position instead.
        let big = Some(Anchor::Field(ScreenRect { x: 0, y: 25, w: 1440, h: 875 }));
        assert_eq!(overlay_origin(big, Some((200, 100)), (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((200.0, 500.0)));
    }

    #[test]
    fn remembered_then_default() {
        let s = two_screens();
        // Remembered on the external screen.
        assert_eq!(overlay_origin(None, Some((1600, 50)), (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((1600.0, 550.0)));
        // On no screen any more (a display was unplugged): the default.
        assert_eq!(overlay_origin(None, Some((5000, 50)), (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((400.0, 48.0)));
        // A caret scrolled out of sight (off every screen) is no anchor.
        let off = Some(Anchor::Caret { x: 300, y: 2000, h: 17 });
        assert_eq!(overlay_origin(off, Some((200, 100)), (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((200.0, 500.0)));
    }

    #[test]
    fn a_dragged_position_is_stored_in_points() {
        // tao: the top-left in points times the scale of the window's screen.
        assert_eq!(points_from_physical((2880, 1000), 2.0), (1440, 500));
        assert_eq!(points_from_physical((-3840, 201), 2.0), (-1920, 101));
        assert_eq!(points_from_physical((1600, 50), 1.0), (1600, 50));
        assert_eq!(points_from_physical((300, 30), 1.5), (200, 20));
        // A broken scale factor leaves the value alone.
        assert_eq!(points_from_physical((300, 30), 0.0), (300, 30));
        assert_eq!(points_from_physical((300, 30), f64::NAN), (300, 30));
        // Stored on a Retina screen, placed back exactly there (no 2x offset).
        let s = two_screens();
        let p = points_from_physical((800, 400), 2.0);
        assert_eq!(overlay_origin(None, Some(p), (700.0, 400.0), &s, (640.0, 300.0), 48.0), Some((400.0, 900.0 - 200.0 - 300.0)));
    }

    #[test]
    fn the_overlay_kind_follows_its_size() {
        assert_eq!(kind_of_size(crate::overlay::REPLY_SIZE), OverlayKind::Reply);
        assert_eq!(kind_of_size(crate::overlay::DICTATION_SIZE), OverlayKind::Dictation);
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
