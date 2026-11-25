//! Overlay window behaviour: shown on every Space and above full-screen apps,
//! takes key focus for the picker (vPrompt is an accessory app, so it has to
//! activate itself first), and hides the app again once no window is left so
//! the app the user came from stays active.
//!
//! Everything here touches NSWindow / NSApplication and must run on the main
//! thread; callers post it with `run_on_main_thread`. Each function returns
//! early (does nothing) when it is not on the main thread.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior};

/// Collection behaviour of the overlay: joins every Space, may sit above a
/// full-screen window, and does not move with Mission Control.
pub fn overlay_collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
}

fn ns_window<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) -> Option<&NSWindow> {
    let p = w.ns_window().ok()?;
    // SAFETY: tauri returns the window's live NSWindow; `w` keeps it alive for
    // the borrow, and we only use it on the main thread.
    (!p.is_null()).then(|| unsafe { &*p.cast::<NSWindow>() })
}

/// Shows the overlay (main thread). With `focus`, activates vPrompt first so
/// the overlay can become the key window and receive Space / Esc.
pub fn show_overlay<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, focus: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    // `hide_app_if_idle` may have hidden us; a hidden app's windows stay invisible.
    if app.isHidden() {
        app.unhideWithoutActivation();
    }
    if let Some(ns) = ns_window(w) {
        // Idempotent; re-applied on every show so nothing can reset it.
        ns.setCollectionBehavior(overlay_collection_behavior());
        ns.setLevel(NSFloatingWindowLevel);
    }
    let _ = w.show();
    if focus {
        activate(&app);
        let _ = w.set_focus();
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
}

#[cfg(debug_assertions)]
pub fn probe_state<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) -> Option<ProbeState> {
    let mtm = MainThreadMarker::new()?;
    let ns = ns_window(w)?;
    let app = NSApplication::sharedApplication(mtm);
    Some(ProbeState { visible: ns.isVisible(), key: ns.isKeyWindow(), app_active: app.isActive(), app_hidden: app.isHidden() })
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
}
