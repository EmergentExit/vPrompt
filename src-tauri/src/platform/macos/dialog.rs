//! Native close-confirmation dialog (NSAlert): Hide to menu bar / Quit / Cancel
//! with a "remember my choice" suppression checkbox. Always runs on the main
//! thread (called directly when already there, else via `run_on_main_thread`).

use std::sync::mpsc;
use std::time::Duration;

use crate::settings::CloseChoice;
use vprompt_core::prompt::lang::Lang;

/// (message, informative text, hide, quit, cancel, remember) in `lang`.
/// Same wording as the Windows dialog, with "menu bar" for the tray.
pub fn texts(lang: Lang) -> (&'static str, &'static str, &'static str, &'static str, &'static str, &'static str) {
    match lang {
        Lang::Zh => ("vPrompt", "关闭 vPrompt，还是隐藏到菜单栏？", "隐藏到菜单栏", "退出", "取消", "记住我的选择"),
        Lang::En => ("vPrompt", "Quit vPrompt or hide to the menu bar?", "Hide to menu bar", "Quit", "Cancel", "Remember my choice"),
    }
}

/// Maps the NSAlert response (1000 + button index; Hide, Quit, Cancel).
pub fn choice_from_response(response: isize) -> Option<CloseChoice> {
    match response {
        1000 => Some(CloseChoice::Hide),
        1001 => Some(CloseChoice::Quit),
        _ => None,
    }
}

/// Shows the alert; must be called on the main thread.
fn show_alert(lang: Lang) -> Option<(CloseChoice, bool)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSControlStateValueOn};
    use objc2_foundation::NSString;
    let mtm = MainThreadMarker::new()?;
    let (title, info, hide, quit, cancel, remember) = texts(lang);
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(info));
    // Hide first and default: closing a window must never be a surprise quit.
    alert.addButtonWithTitle(&NSString::from_str(hide));
    alert.addButtonWithTitle(&NSString::from_str(quit));
    alert.addButtonWithTitle(&NSString::from_str(cancel));
    alert.setShowsSuppressionButton(true);
    if let Some(b) = alert.suppressionButton() {
        b.setTitle(&NSString::from_str(remember));
    }
    let response = alert.runModal();
    let remembered = alert
        .suppressionButton()
        .is_some_and(|b| b.state() == NSControlStateValueOn);
    choice_from_response(response).map(|c| (c, remembered))
}

/// Shows the dialog for `win` and returns the choice plus whether "remember"
/// was ticked. None when cancelled or not shown (caller hides).
pub fn ask_close<R: tauri::Runtime>(win: &tauri::WebviewWindow<R>, lang: Lang) -> Option<(CloseChoice, bool)> {
    if objc2::MainThreadMarker::new().is_some() {
        return show_alert(lang);
    }
    let (tx, rx) = mpsc::channel();
    win.run_on_main_thread(move || {
        let _ = tx.send(show_alert(lang));
    })
    .ok()?;
    // The user may take as long as they like; only a dropped sender ends this.
    loop {
        match rx.recv_timeout(Duration::from_secs(3600)) {
            Ok(v) => return v,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_map_to_choices() {
        assert_eq!(choice_from_response(1000), Some(CloseChoice::Hide));
        assert_eq!(choice_from_response(1001), Some(CloseChoice::Quit));
        assert_eq!(choice_from_response(1002), None);
        assert_eq!(choice_from_response(0), None);
    }

    #[test]
    fn texts_exist_in_both_languages() {
        let zh = texts(Lang::Zh);
        let en = texts(Lang::En);
        assert_eq!(zh.5, "记住我的选择");
        assert_eq!(en.5, "Remember my choice");
        assert_ne!(zh.1, en.1);
    }
}
