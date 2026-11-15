//! Registry autostart entries. The Tauri autostart plugin names the Run value
//! after the product name, so the rename changed it from `vText` to `vPrompt`;
//! the old value is removed once at startup.

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
};
use windows::core::HSTRING;

const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
/// Task Manager's startup-apps switch for Run values.
const APPROVED_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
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

fn reg_bytes(root: HKEY, key: &str, name: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let mut len = 0u32;
    // SAFETY: valid strings; the first call only asks for the size.
    if unsafe { RegGetValueW(root, &k, &n, flags, None, None, Some(&mut len)) }.0 != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: `buf` holds `len` bytes.
    let st = unsafe { RegGetValueW(root, &k, &n, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    if st.0 != 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(buf)
}

/// A Run value's command line in `run_key` (HKCU first, then HKLM) and whether
/// Task Manager marks it disabled in `approved_key` (a disabled entry has a
/// non-zero timestamp in its last 8 bytes; missing = enabled).
pub(crate) fn entry_in(run_key: &str, approved_key: &str, name: &str) -> (Option<String>, bool) {
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Some(b) = reg_bytes(root, run_key, name, RRF_RT_REG_SZ) else { continue };
        let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let cmd = String::from_utf16_lossy(&w).trim_end_matches('\0').to_string();
        let disabled = reg_bytes(root, approved_key, name, RRF_RT_REG_BINARY)
            .is_some_and(|v| v.len() >= 8 && v.iter().rev().take(8).any(|x| *x != 0));
        return (Some(cmd), disabled);
    }
    (None, false)
}

/// The autostart Run entry named `name` (the product name).
pub fn entry(name: &str) -> (Option<String>, bool) {
    entry_in(RUN_KEY, APPROVED_KEY, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: reads values written under a throwaway HKCU test key (removed after).
    #[test]
    #[ignore]
    fn reads_run_value_and_task_manager_state() {
        let base = r"HKCU\Software\vPrompt-test-autostart";
        let reg = |args: &[&str]| std::process::Command::new("reg").args(args).output().unwrap();
        let (run, ok) = (format!(r"{base}\Run"), format!(r"{base}\Approved"));
        let (run_k, ok_k) = (r"Software\vPrompt-test-autostart\Run", r"Software\vPrompt-test-autostart\Approved");
        reg(&["add", &run, "/v", "vPrompt", "/t", "REG_SZ", "/d", r"C:\x y\vprompt.exe --autostart", "/f"]);
        assert_eq!(entry_in(run_k, ok_k, "vPrompt"), (Some(r"C:\x y\vprompt.exe --autostart".into()), false));
        reg(&["add", &ok, "/v", "vPrompt", "/t", "REG_BINARY", "/d", "020000000000000000000000", "/f"]);
        assert_eq!(entry_in(run_k, ok_k, "vPrompt").1, false, "enabled bytes");
        reg(&["add", &ok, "/v", "vPrompt", "/t", "REG_BINARY", "/d", "0300000012345678ABCDEF01", "/f"]);
        assert_eq!(entry_in(run_k, ok_k, "vPrompt").1, true, "disabled in Task Manager");
        assert_eq!(entry_in(run_k, ok_k, "missing"), (None, false));
        reg(&["delete", base, "/f"]);
        println!("real vPrompt entry: {:?}", entry("vPrompt"));
    }
}
