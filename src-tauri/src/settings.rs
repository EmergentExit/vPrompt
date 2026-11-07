//! User settings, stored as JSON at `%APPDATA%\vText\settings.json`.
//! The API key is not a setting: it lives only in the OS credential store.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::local::models::{LicenseAcceptance, ModelUrls};

/// Ctrl+Alt+Space was the plan default but is taken by another program on the dev machine.
pub const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
pub const OUTPUT_LANGS: [&str; 3] = ["auto", "zh", "en"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Cloud,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// "auto" | "zh" | "en".
    pub output_lang: String,
    pub hotkey: String,
    /// Input device name; None = system default.
    pub mic: Option<String>,
    pub model_urls: ModelUrls,
    /// R2T2 license acceptance; only the backend records it.
    pub license: Option<LicenseAcceptance>,
    pub onboarded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Cloud,
            output_lang: "auto".into(),
            hotkey: DEFAULT_HOTKEY.into(),
            mic: None,
            model_urls: ModelUrls::default(),
            license: None,
            onboarded: false,
        }
    }
}

/// `<appdata>\vText\settings.json`.
pub fn settings_path_from(appdata: Option<OsString>) -> Option<PathBuf> {
    Some(PathBuf::from(appdata.filter(|v| !v.is_empty())?).join("vText").join("settings.json"))
}

/// `%APPDATA%\vText\settings.json` (VTEXT_SETTINGS overrides, for dev/tests).
pub fn default_settings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("VTEXT_SETTINGS").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    settings_path_from(std::env::var_os("APPDATA"))
}

impl Settings {
    /// Missing or unreadable file: defaults. Missing fields: their defaults.
    pub fn load_from(path: &Path) -> Settings {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Atomic write (temp file + rename), creating the directory.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !OUTPUT_LANGS.contains(&self.output_lang.as_str()) {
            return Err(format!("invalid output_lang {:?} (auto, zh, en)", self.output_lang));
        }
        if self.hotkey.trim().is_empty() {
            return Err("hotkey is empty".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::hardware::Tier;
    use crate::local::models::{ModelUrls, record_acceptance};

    #[test]
    fn settings_roundtrip_and_defaults() {
        let d = Settings::default();
        assert_eq!(d.mode, Mode::Cloud);
        assert_eq!(d.output_lang, "auto");
        assert_eq!(d.hotkey, "Ctrl+Shift+Space");
        assert_eq!(d.mic, None);
        assert_eq!(d.model_urls, ModelUrls::default());
        assert!(d.model_urls.llm_for(Tier::Gpu).contains("gemma-4-E4B"));
        assert!(d.model_urls.llm_for(Tier::Cpu).contains("Qwen3.5-2B"));
        assert!(d.license.is_none());
        assert!(!d.onboarded);

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("vText").join("settings.json");
        // Missing file: defaults.
        assert_eq!(Settings::load_from(&p), d);

        let mut s = d.clone();
        s.mode = Mode::Local;
        s.output_lang = "en".into();
        s.mic = Some("USB Mic".into());
        s.onboarded = true;
        record_acceptance(&mut s.license, "license text", 42);
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(raw.contains("\"mode\": \"local\""), "{raw}");
        assert!(!raw.to_lowercase().contains("api_key"), "{raw}");

        // Partial file: missing fields take defaults.
        std::fs::write(&p, r#"{"mode":"local","output_lang":"zh"}"#).unwrap();
        let l = Settings::load_from(&p);
        assert_eq!((l.mode, l.output_lang.as_str()), (Mode::Local, "zh"));
        assert_eq!(l.hotkey, "Ctrl+Shift+Space");
        assert_eq!(l.model_urls, ModelUrls::default());

        // Corrupt file: defaults, no panic.
        std::fs::write(&p, "{not json").unwrap();
        assert_eq!(Settings::load_from(&p), d);
    }

    #[test]
    fn settings_path_under_appdata() {
        let p = settings_path_from(Some(r"C:\Users\u\AppData\Roaming".into())).unwrap();
        assert!(p.ends_with(r"vText\settings.json"), "{}", p.display());
        assert!(settings_path_from(None).is_none());
    }

    #[test]
    fn output_lang_and_hotkey_are_validated() {
        let mut s = Settings::default();
        assert!(s.validate().is_ok());
        s.output_lang = "fr".into();
        assert!(s.validate().is_err());
        s.output_lang = "zh".into();
        s.hotkey = "  ".into();
        assert!(s.validate().is_err());
    }
}
