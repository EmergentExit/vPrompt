//! Per-user data roots. Windows keeps `%LOCALAPPDATA%` / `%APPDATA%`; macOS
//! uses `~/Library/Application Support`. Callers append `vPrompt/...`.

use std::ffi::OsString;
use std::path::PathBuf;

/// `<home>/Library/Application Support`; None when `home` is unset or empty.
pub fn mac_support_from(home: Option<OsString>) -> Option<PathBuf> {
    home.filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("Library").join("Application Support"))
}

/// Machine-local data root (`%LOCALAPPDATA%`; macOS Application Support).
#[cfg(windows)]
pub fn local_data_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// Machine-local data root (`%LOCALAPPDATA%`; macOS Application Support).
#[cfg(not(windows))]
pub fn local_data_base() -> Option<PathBuf> {
    mac_support_from(std::env::var_os("HOME"))
}

/// Roaming data root (`%APPDATA%`; macOS Application Support).
#[cfg(windows)]
pub fn roaming_data_base() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

/// Roaming data root (`%APPDATA%`; macOS Application Support).
#[cfg(not(windows))]
pub fn roaming_data_base() -> Option<PathBuf> {
    local_data_base()
}

/// The user's home: `USERPROFILE`, else `HOME` (both must be non-empty).
pub fn home_dir() -> Option<PathBuf> {
    ["USERPROFILE", "HOME"]
        .iter()
        .filter_map(|k| std::env::var_os(k))
        .find(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_support_is_under_library() {
        assert_eq!(
            mac_support_from(Some("/Users/u".into())),
            Some(PathBuf::from("/Users/u/Library/Application Support"))
        );
        assert_eq!(mac_support_from(Some("".into())), None);
        assert_eq!(mac_support_from(None), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_settings_and_events_share_the_vprompt_folder() {
        let base = local_data_base().unwrap();
        assert!(base.ends_with("Library/Application Support"));
        assert_eq!(roaming_data_base(), Some(base));
    }
}
