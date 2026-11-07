//! Tray icon and menu: Settings, Install Claude Code hooks, Quit.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Runtime};
use vtext_core::prompt::lang::Lang;

use crate::overlay::show_settings;

pub const TRAY_ID: &str = "vtext";

pub fn labels(lang: Lang) -> [&'static str; 3] {
    match lang {
        Lang::Zh => ["设置", "安装 Claude Code 插件", "退出"],
        Lang::En => ["Settings", "Install Claude Code hooks", "Quit"],
    }
}

fn menu<R: Runtime>(app: &AppHandle<R>, lang: Lang) -> tauri::Result<Menu<R>> {
    let [settings, hooks, quit] = labels(lang);
    let settings = MenuItem::with_id(app, "settings", settings, true, None::<&str>)?;
    let hooks = MenuItem::with_id(app, "hooks", hooks, true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", quit, true, None::<&str>)?;
    Menu::with_items(app, &[&settings, &hooks, &sep, &quit])
}

pub fn build<R: Runtime>(app: &AppHandle<R>, lang: Lang) -> tauri::Result<()> {
    let mut b = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("vText")
        .menu(&menu(app, lang)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "settings" => show_settings(app),
            "hooks" => crate::app::install_hooks_from_tray(app),
            "quit" => crate::app::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_settings(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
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
        assert_eq!(labels(Lang::Zh), ["设置", "安装 Claude Code 插件", "退出"]);
        assert_eq!(labels(Lang::En), ["Settings", "Install Claude Code hooks", "Quit"]);
    }
}
