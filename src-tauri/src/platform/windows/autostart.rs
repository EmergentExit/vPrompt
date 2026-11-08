//! Registry autostart entries. The Tauri autostart plugin names the Run value
//! after the product name, so the rename changed it from `vText` to `vPrompt`;
//! the old value is removed once at startup.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
use windows::core::HSTRING;

const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
/// The Run value name written by the pre-rename releases (product name).
pub const LEGACY_APP_NAME: &str = "vText";

/// Deletes the old `vText` Run value. A missing value (or key) is not an error.
/// Returns whether a value was removed.
pub fn remove_legacy_entry() -> std::io::Result<bool> {
    let key = HSTRING::from(RUN_KEY);
    let name = HSTRING::from(LEGACY_APP_NAME);
    // SAFETY: both strings outlive the call and are valid PCWSTR parameters.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &name) };
    match status.0 {
        0 => Ok(true),
        // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND: nothing to remove.
        2 | 3 => Ok(false),
        code => Err(std::io::Error::from_raw_os_error(code as i32)),
    }
}
