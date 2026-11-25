//! Tray icon and menu: Settings, Quit. (Claude Code integration is invisible.)

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Runtime};
use vprompt_core::prompt::lang::Lang;

use crate::overlay::show_settings;
use crate::settings::Mode;

pub const TRAY_ID: &str = "vprompt";

/// Tooltip with the active hotkey and mode, visible without opening Settings.
pub fn tooltip_text(hotkey: &str, mode: Mode, lang: Lang) -> String {
    #[cfg(target_os = "macos")]
    let hotkey = &crate::platform::macos::keylabel::key_label(hotkey);
    match (lang, mode) {
        (Lang::Zh, Mode::Local) => format!("vPrompt · 按住 {hotkey} 说话 · 本地模式"),
        (Lang::Zh, Mode::Cloud) => format!("vPrompt · 按住 {hotkey} 说话 · 云端模式"),
        (Lang::En, Mode::Local) => format!("vPrompt · Hold {hotkey} to talk · Local mode"),
        (Lang::En, Mode::Cloud) => format!("vPrompt · Hold {hotkey} to talk · Cloud mode"),
    }
}

/// Updates the tray tooltip after a settings change.
pub fn set_tooltip<R: Runtime>(app: &AppHandle<R>, hotkey: &str, mode: Mode, lang: Lang) {
    if let Some(t) = app.tray_by_id(TRAY_ID) {
        let _ = t.set_tooltip(Some(tooltip_text(hotkey, mode, lang)));
    }
}

pub fn labels(lang: Lang) -> [&'static str; 2] {
    match lang {
        Lang::Zh => ["设置", "退出"],
        Lang::En => ["Settings", "Quit"],
    }
}

fn menu<R: Runtime>(app: &AppHandle<R>, lang: Lang) -> tauri::Result<Menu<R>> {
    let [settings, quit] = labels(lang);
    let settings = MenuItem::with_id(app, "settings", settings, true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", quit, true, None::<&str>)?;
    Menu::with_items(app, &[&settings, &sep, &quit])
}

pub fn build<R: Runtime>(app: &AppHandle<R>, lang: Lang) -> tauri::Result<()> {
    let mut b = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("vPrompt")
        .menu(&menu(app, lang)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "settings" => show_settings(app),
            "quit" => crate::app::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_settings(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        #[cfg(target_os = "macos")]
        {
            // Template image: black silhouette (alpha kept) so macOS tints it
            // for light/dark menu bars.
            let mut rgba = icon.rgba().to_vec();
            for (i, byte) in rgba.iter_mut().enumerate() {
                if i % 4 != 3 {
                    *byte = 0;
                }
            }
            b = b
                .icon(tauri::image::Image::new_owned(rgba, icon.width(), icon.height()))
                .icon_as_template(true);
        }
        #[cfg(not(target_os = "macos"))]
        {
            b = b.icon(icon.clone());
        }
    }
    b.build(app)?;
    Ok(())
}

/// Re-labels the menu after an output-language change.
pub fn set_lang<R: Runtime>(app: &AppHandle<R>, lang: Lang) {
    if let Some(t) = app.tray_by_id(TRAY_ID) {
        if let Ok(m) = menu(app, lang) {
            let _ = t.set_menu(Some(m));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_zh_en() {
        assert_eq!(labels(Lang::Zh), ["设置", "退出"]);
        assert_eq!(labels(Lang::En), ["Settings", "Quit"]);
        // No hook UI anywhere.
        for l in [Lang::Zh, Lang::En] {
            for label in labels(l) {
                assert!(!label.to_lowercase().contains("hook"), "{label}");
                assert!(!label.contains("钩子"), "{label}");
            }
        }
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn tooltip_shows_hotkey_and_mode() {
        assert_eq!(
            tooltip_text("Ctrl+Shift+Space", Mode::Cloud, Lang::Zh),
            "vPrompt · 按住 Ctrl+Shift+Space 说话 · 云端模式"
        );
        assert_eq!(
            tooltip_text("Ctrl+Shift+Space", Mode::Local, Lang::En),
            "vPrompt · Hold Ctrl+Shift+Space to talk · Local mode"
        );
        assert!(tooltip_text("F5", Mode::Local, Lang::Zh).contains("本地模式"));
        assert!(tooltip_text("F5", Mode::Cloud, Lang::En).contains("Cloud mode"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn tooltip_shows_mac_hotkey_label_and_mode() {
        assert_eq!(
            tooltip_text("Ctrl+Shift+Space", Mode::Cloud, Lang::Zh),
            "vPrompt · 按住 ⌃⇧Space 说话 · 云端模式"
        );
        assert_eq!(
            tooltip_text("Ctrl+Shift+Space", Mode::Local, Lang::En),
            "vPrompt · Hold ⌃⇧Space to talk · Local mode"
        );
    }
}
