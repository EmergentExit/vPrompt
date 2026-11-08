//! Native close-confirmation dialog (Windows TaskDialog): Quit / Hide with a
//! "remember my choice" verification checkbox.

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Controls::{
    TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION,
    TDF_POSITION_RELATIVE_TO_WINDOW,
};

use crate::settings::{CloseChoice, CloseAction};
use vtext_core::prompt::lang::Lang;

const ID_QUIT: i32 = 101;
const ID_HIDE: i32 = 102;

/// Shows the dialog and returns the choice plus whether "remember" was ticked.
/// None when the dialog was cancelled or could not be shown (caller hides).
pub fn ask_close(parent: Option<isize>, lang: Lang) -> Option<(CloseChoice, bool)> {
    let (title, question, quit, hide, remember) = match lang {
        Lang::Zh => (
            "vText",
            "关闭 vText，还是隐藏到托盘？",
            "退出",
            "隐藏到托盘",
            "记住我的选择",
        ),
        Lang::En => (
            "vText",
            "Quit vText or hide to tray?",
            "Quit",
            "Hide to tray",
            "Remember my choice",
        ),
    };
    let (title, question, quit, hide, remember) = (
        HSTRING::from(title),
        HSTRING::from(question),
        HSTRING::from(quit),
        HSTRING::from(hide),
        HSTRING::from(remember),
    );
    // Hide first and default: closing a window must never be a surprise quit.
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: ID_HIDE, pszButtonText: PCWSTR(hide.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: ID_QUIT, pszButtonText: PCWSTR(quit.as_ptr()) },
    ];
    let mut cfg = TASKDIALOGCONFIG::default();
    cfg.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
    cfg.hwndParent = HWND(parent.unwrap_or(0) as _);
    cfg.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW;
    cfg.pszWindowTitle = PCWSTR(title.as_ptr());
    cfg.pszMainInstruction = PCWSTR(question.as_ptr());
    cfg.pszVerificationText = PCWSTR(remember.as_ptr());
    cfg.cButtons = buttons.len() as u32;
    cfg.pButtons = buttons.as_ptr();
    cfg.nDefaultButton = ID_HIDE;
    let mut pressed = 0i32;
    let mut verified = BOOL(0);
    let ok = unsafe {
        TaskDialogIndirect(&cfg, Some(&mut pressed), None, Some(&mut verified))
    };
    if ok.is_err() {
        return None;
    }
    let choice = match pressed {
        ID_QUIT => CloseChoice::Quit,
        ID_HIDE => CloseChoice::Hide,
        _ => return None,
    };
    Some((choice, verified.as_bool()))
}

/// The stored action after the dialog: Ask keeps asking.
pub fn remembered_action(choice: CloseChoice, remember: bool) -> CloseAction {
    CloseAction::remembered(choice, remember).unwrap_or(CloseAction::Ask)
}
