//! User settings, stored as JSON at `%APPDATA%\vPrompt\settings.json` (macOS: `~/Library/Application Support/vPrompt`).
//! The API key is not a setting: it lives only in the OS credential store.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::local::hardware::LocalTierPref;
use crate::local::models::{LicenseAcceptance, ModelUrls};

/// Ctrl+Alt+Space was the plan default but is taken by another program on the dev machine.
pub const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
/// Reply assistant (galgame-style choices for a chat message).
/// Ctrl+Alt+R: Alt+Shift is the Windows input-language toggle on Chinese systems.
pub const DEFAULT_REPLY_HOTKEY: &str = "Ctrl+Alt+R";
/// The first build's default, migrated once (`migrate_reply_hotkey`).
pub const OLD_REPLY_HOTKEY: &str = "Alt+Shift+R";
pub const OUTPUT_LANGS: [&str; 3] = ["auto", "zh", "en"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Cloud,
    Local,
}

/// What closing a window does: ask (default), hide to the tray, or quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloseAction {
    #[default]
    Ask,
    Hide,
    Quit,
}

/// The choice made in the close dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    Hide,
    Quit,
}

impl CloseAction {
    /// True when the native close dialog must be shown. A legacy remembered
    /// "quit" still asks: closing a window must never exit on its own.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn needs_dialog(self) -> bool {
        matches!(self, CloseAction::Ask | CloseAction::Quit)
    }

    /// What to persist when the user ticked "remember"; None when they did not.
    /// "Quit" is never remembered: only an explicit dialog/tray Quit may exit.
    pub fn remembered(choice: CloseChoice, remember: bool) -> Option<CloseAction> {
        if !remember {
            return None;
        }
        match choice {
            CloseChoice::Hide => Some(CloseAction::Hide),
            CloseChoice::Quit => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    /// "auto" | "zh" | "en".
    pub output_lang: String,
    pub hotkey: String,
    /// Reply assistant hotkey (pressed, not held). Inert until onboarding finishes.
    pub reply_hotkey: String,
    /// The first build defaulted the reply hotkey to Alt+Shift+R (the Windows
    /// input-language toggle); false until that default was migrated once.
    /// Missing in old files (false); true in new ones.
    #[serde(default)]
    pub reply_hotkey_v2: bool,
    /// Input device name; None = system default.
    pub mic: Option<String>,
    /// Folder for the installed hook copy; None = `%LOCALAPPDATA%\vPrompt\bin`.
    pub hook_dir: Option<String>,
    /// Folder for downloaded models; None = `%LOCALAPPDATA%\vPrompt\models`.
    pub models_dir: Option<String>,
    /// Project folder for hotwords/symbols; None = derive from the session cwd.
    pub project_dir: Option<String>,
    /// Local setup choice; "auto" = the best this machine can run.
    pub local_tier_pref: LocalTierPref,
    pub model_urls: ModelUrls,
    /// R2T2 license acceptance; only the backend records it.
    pub license: Option<LicenseAcceptance>,
    pub onboarded: bool,
    /// Start vPrompt with Windows; on by default.
    pub autostart: bool,
    /// What the window close button does.
    pub close_action: CloseAction,
    /// Where the user last dragged the dictation overlay (physical screen px).
    pub overlay_pos: Option<(i32, i32)>,
    /// Same for the reply assistant overlay.
    pub reply_overlay_pos: Option<(i32, i32)>,
    /// User templates; matched before the built-ins.
    pub templates: Vec<CustomTemplate>,
}

/// A user template from Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomTemplate {
    /// Stable id (`u-...`), never a built-in id.
    pub id: String,
    pub name: String,
    /// What the output should look like (free text).
    pub instructions: String,
    /// Process names (with or without `.exe`).
    pub processes: Vec<String>,
    /// Window-title keywords.
    pub title_keywords: Vec<String>,
    /// "auto" | "zh" | "en".
    pub lang: String,
}

/// Match rules of user templates, in list order.
pub fn template_rules(templates: &[CustomTemplate]) -> Vec<vprompt_core::template::TemplateRule> {
    templates
        .iter()
        .map(|t| vprompt_core::template::TemplateRule {
            id: t.id.clone(),
            processes: t.processes.clone(),
            title_keywords: t.title_keywords.clone(),
        })
        .collect()
}

impl Default for CustomTemplate {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            instructions: String::new(),
            processes: Vec::new(),
            title_keywords: Vec::new(),
            lang: "auto".into(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Cloud,
            output_lang: "auto".into(),
            hotkey: DEFAULT_HOTKEY.into(),
            reply_hotkey: DEFAULT_REPLY_HOTKEY.into(),
            reply_hotkey_v2: true,
            mic: None,
            hook_dir: None,
            models_dir: None,
            project_dir: None,
            local_tier_pref: LocalTierPref::Auto,
            model_urls: ModelUrls::default(),
            license: None,
            onboarded: false,
            autostart: true,
            close_action: CloseAction::Ask,
            overlay_pos: None,
            reply_overlay_pos: None,
            templates: Vec::new(),
        }
    }
}

/// True when this process was launched by the autostart entry (start hidden).
pub fn start_hidden(args: &[String]) -> bool {
    args.iter().any(|a| a == "--autostart")
}

/// Whether the Settings/onboarding window opens at startup. An autostart
/// launch stays hidden unless something needs the user (a hotkey that could
/// not be registered is also reported in the tray).
pub fn show_window_at_start(onboarded: bool, hidden: bool, hotkey_failed: bool) -> bool {
    !onboarded || (hotkey_failed && !hidden)
}

/// Backup copies of an unusable settings file that are kept.
const BAD_COPIES: usize = 3;

/// Reads the file; a sharing violation (sync tool, antivirus) is retried briefly.
fn read_settings_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && path.is_file() && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            r => return r,
        }
    }
}

/// Copies the original settings file to `<name>.bad-<unix ms>` and keeps the newest 3.
fn backup_bad(path: &Path, bytes: Option<&[u8]>) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().map(|n| n.to_string_lossy().into_owned())) else {
        return;
    };
    let prefix = format!("{name}.bad-");
    let mut ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let mut dest = dir.join(format!("{prefix}{ms:015}"));
    while dest.exists() {
        ms += 1;
        dest = dir.join(format!("{prefix}{ms:015}"));
    }
    let r = match bytes {
        Some(b) => std::fs::write(&dest, b),
        None => std::fs::copy(path, &dest).map(|_| ()),
    };
    match r {
        Ok(()) => crate::logging::warn(&format!("settings: original kept as {}", dest.display())),
        Err(e) => crate::logging::warn(&format!("settings: could not keep a copy of the original: {e}")),
    }
    let mut copies: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix)))
                .collect()
        })
        .unwrap_or_default();
    copies.sort();
    let extra = copies.len().saturating_sub(BAD_COPIES);
    for old in &copies[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

/// Settings from a JSON object, keeping every readable part (see `load_from`).
/// Returns the dropped parts (`hotkey`, `model_urls.server_dir`, `templates[1]`).
fn lenient_settings(file: serde_json::Map<String, serde_json::Value>) -> (Settings, Vec<String>) {
    use serde_json::{Map, Value};
    let ok = |m: &Map<String, Value>| serde_json::from_value::<Settings>(Value::Object(m.clone())).is_ok();
    let mut merged = match serde_json::to_value(Settings::default()) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let mut dropped = Vec::new();
    for (k, v) in file {
        let old = merged.insert(k.clone(), v.clone());
        if ok(&merged) {
            continue;
        }
        let restore = |merged: &mut Map<String, Value>| match &old {
            Some(o) => {
                merged.insert(k.clone(), o.clone());
            }
            None => {
                merged.remove(&k);
            }
        };
        restore(&mut merged);
        match v {
            // A list (templates): element by element.
            Value::Array(items) if old.as_ref().is_some_and(Value::is_array) => {
                merged.insert(k.clone(), Value::Array(Vec::new()));
                for (i, item) in items.into_iter().enumerate() {
                    if let Some(Value::Array(a)) = merged.get_mut(&k) {
                        a.push(item);
                    }
                    if !ok(&merged) {
                        if let Some(Value::Array(a)) = merged.get_mut(&k) {
                            a.pop();
                        }
                        dropped.push(format!("{k}[{i}]"));
                    }
                }
            }
            // A nested struct (model_urls, license): field by field over its defaults.
            Value::Object(fields) => {
                let base = match &old {
                    Some(Value::Object(o)) => o.clone(),
                    _ => Map::new(),
                };
                merged.insert(k.clone(), Value::Object(base));
                if !ok(&merged) {
                    restore(&mut merged);
                    dropped.push(k.clone());
                    continue;
                }
                for (nk, nv) in fields {
                    let prev = match merged.get_mut(&k) {
                        Some(Value::Object(o)) => o.insert(nk.clone(), nv),
                        _ => None,
                    };
                    if !ok(&merged) {
                        if let Some(Value::Object(o)) = merged.get_mut(&k) {
                            match prev {
                                Some(p) => o.insert(nk.clone(), p),
                                None => o.remove(&nk),
                            };
                        }
                        dropped.push(format!("{k}.{nk}"));
                    }
                }
            }
            _ => dropped.push(k.clone()),
        }
    }
    (serde_json::from_value(Value::Object(merged)).unwrap_or_default(), dropped)
}

/// Autostart needs a stable installed exe; debug builds point at `target\debug`
/// and must not write a Run entry to the user's machine.
pub fn autostart_supported(debug_build: bool) -> bool {
    !debug_build
}

/// What the startup check does with the Windows Run entry when autostart is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartFix {
    /// The entry is there and starts this exe.
    Keep,
    /// Write the entry (missing, or it starts another exe path).
    Register,
    /// The user turned vPrompt off in Task Manager's startup apps: leave it off.
    UserDisabled,
}

/// `entry`: the Run value's command line (None when missing); `disabled`: Task
/// Manager marked it disabled; `want`: the command line for this exe.
pub fn autostart_fix(entry: Option<&str>, disabled: bool, want: &str, supported: bool) -> AutostartFix {
    match entry {
        None => AutostartFix::Register,
        Some(_) if disabled => AutostartFix::UserDisabled,
        Some(cmd) if supported && !cmd.trim().eq_ignore_ascii_case(want.trim()) => AutostartFix::Register,
        Some(_) => AutostartFix::Keep,
    }
}

/// `<appdata>\vPrompt\settings.json`.
pub fn settings_path_from(appdata: Option<OsString>) -> Option<PathBuf> {
    Some(PathBuf::from(appdata.filter(|v| !v.is_empty())?).join("vPrompt").join("settings.json"))
}

/// `<appdata>\vText\settings.json` (the pre-rename location; migration source).
// Used by the Windows-only vText migration.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn legacy_settings_path_from(appdata: Option<OsString>) -> Option<PathBuf> {
    Some(PathBuf::from(appdata.filter(|v| !v.is_empty())?).join("vText").join("settings.json"))
}

/// `%APPDATA%\vPrompt\settings.json`, or the macOS Application Support folder (VPROMPT_SETTINGS overrides, for dev/tests).
/// The old `VTEXT_SETTINGS` is still read for one release, with a log line.
pub fn default_settings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("VPROMPT_SETTINGS").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    if let Some(p) = std::env::var_os("VTEXT_SETTINGS").filter(|v| !v.is_empty()) {
        crate::logging::warn("env: VTEXT_SETTINGS is deprecated; use VPROMPT_SETTINGS");
        return Some(PathBuf::from(p));
    }
    settings_path_from(vprompt_core::paths::roaming_data_base().map(PathBuf::into_os_string))
}

/// Creates `dir` when it is missing and checks that it is a writable folder.
/// Errors are localized in the UI by their code prefix:
/// `folder_is_file`, `folder_create_failed: ...`, `folder_not_writable: ...`.
pub fn ensure_dir_writable(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("folder_is_empty".into());
    }
    match std::fs::metadata(dir) {
        Ok(m) if !m.is_dir() => return Err("folder_is_file".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(|e| format!("folder_create_failed: {e}"))?;
        }
        Err(e) => return Err(format!("folder_create_failed: {e}")),
    }
    let probe = dir.join(format!(".vprompt-write-test-{}", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|e| format!("folder_not_writable: {e}"))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

impl Settings {
    /// Missing file: defaults. Missing fields: their defaults. A value this
    /// build cannot read (hand edit, a newer build's value) takes its default
    /// alone: per field, per field of `model_urls` / `license`, per element of
    /// `templates`. Before anything is dropped (or the whole file is unusable)
    /// the original is copied to `settings.json.bad-<ms>` (newest 3 kept), so a
    /// later save never destroys the only copy. A UTF-8 BOM is accepted.
    pub fn load_from(path: &Path) -> Settings {
        Self::load_from_with(path, |p| p.exists())
    }

    /// `load_from`, with model sources still at a v0.1.0 dev path that `exists`
    /// says is absent replaced by the official sources (see `repair_stale_dev`).
    pub fn load_from_with(path: &Path, exists: impl Fn(&Path) -> bool) -> Settings {
        let mut s = Self::load_raw(path);
        let fixed = s.model_urls.repair_stale_dev(exists);
        if !fixed.is_empty() {
            crate::logging::info(&format!("settings: old dev model paths replaced by official sources: {}", fixed.join(", ")));
        }
        s
    }

    fn load_raw(path: &Path) -> Settings {
        let bytes = match read_settings_file(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                crate::logging::warn(&format!("settings: file unreadable ({e}); using defaults"));
                backup_bad(path, None);
                return Settings::default();
            }
        };
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        if let Ok(s) = serde_json::from_slice(body) {
            return s;
        }
        let Ok(serde_json::Value::Object(file)) = serde_json::from_slice::<serde_json::Value>(body) else {
            crate::logging::warn("settings: file is not a JSON object; using defaults");
            backup_bad(path, Some(&bytes));
            return Settings::default();
        };
        let (s, dropped) = lenient_settings(file);
        if !dropped.is_empty() {
            crate::logging::warn(&format!("settings: unreadable {}; using defaults for them", dropped.join(", ")));
            backup_bad(path, Some(&bytes));
        }
        s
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

    /// Match rules of the user templates, in list order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn template_rules(&self) -> Vec<vprompt_core::template::TemplateRule> {
        template_rules(&self.templates)
    }

    /// One-time move off the old Alt+Shift+R default. True when changed (save it).
    pub fn migrate_reply_hotkey(&mut self) -> bool {
        if self.reply_hotkey_v2 {
            return false;
        }
        self.reply_hotkey_v2 = true;
        if self.reply_hotkey == OLD_REPLY_HOTKEY && self.hotkey != DEFAULT_REPLY_HOTKEY {
            self.reply_hotkey = DEFAULT_REPLY_HOTKEY.into();
        }
        true
    }

    pub fn validate(&self) -> Result<(), String> {
        if !OUTPUT_LANGS.contains(&self.output_lang.as_str()) {
            return Err(format!("invalid output_lang {:?} (auto, zh, en)", self.output_lang));
        }
        if self.hotkey.trim().is_empty() {
            return Err("hotkey is empty".into());
        }
        if self.reply_hotkey.trim().is_empty() {
            return Err("reply_hotkey_empty".into());
        }
        // Error codes carry the list index; the UI shows them next to that template.
        let mut ids = std::collections::HashSet::new();
        for (i, t) in self.templates.iter().enumerate() {
            let id = t.id.trim();
            if id.is_empty() || vprompt_core::template::is_builtin(id) || !ids.insert(id) {
                return Err(format!("template_id_invalid: {i}"));
            }
            if t.name.trim().is_empty() {
                return Err(format!("template_name_empty: {i}"));
            }
            if t.instructions.trim().is_empty() {
                return Err(format!("template_instructions_empty: {i}"));
            }
            if !OUTPUT_LANGS.contains(&t.lang.as_str()) {
                return Err(format!("template_lang_invalid: {i}"));
            }
            // A title keyword applies to any window: short ones would match almost everything.
            let min = vprompt_core::template::detect::MIN_KEYWORD_CHARS;
            if t.title_keywords.iter().any(|k| !k.trim().is_empty() && k.trim().chars().count() < min) {
                return Err(format!("template_keyword_short: {i}"));
            }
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
    fn v010_dev_paths_are_repaired_on_load_where_the_files_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut old = Settings::default();
        old.model_urls = ModelUrls::dev();
        old.save_to(&p).unwrap();
        // A teammate's machine: none of the dev files exist.
        assert_eq!(Settings::load_from_with(&p, |_| false).model_urls, ModelUrls::default());
        // The developer PC: kept as saved.
        assert_eq!(Settings::load_from_with(&p, |_| true).model_urls, ModelUrls::dev());
    }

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
        let p = dir.path().join("vPrompt").join("settings.json");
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
    fn one_bad_field_does_not_reset_the_other_settings() {
        // A value this build cannot read (hand edit, or a newer build's enum
        // value after a downgrade) must not throw away onboarding, the hotkey
        // and the user templates.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(
            &p,
            r#"{"mode":"local","onboarded":true,"hotkey":"Ctrl+Alt+K","local_tier_pref":"npu",
                "close_action":5,"output_lang":null,
                "templates":[{"id":"u-1","name":"Slack","instructions":"short","processes":["slack"]}]}"#,
        )
        .unwrap();
        let s = Settings::load_from(&p);
        assert!(s.onboarded);
        assert_eq!((s.mode, s.hotkey.as_str()), (Mode::Local, "Ctrl+Alt+K"));
        assert_eq!(s.templates.len(), 1);
        // Only the unreadable fields take their defaults.
        assert_eq!(s.local_tier_pref, LocalTierPref::Auto);
        assert_eq!(s.close_action, CloseAction::Ask);
        assert_eq!(s.output_lang, "auto");
        // Not an object at all: defaults.
        std::fs::write(&p, "[1,2]").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
    }

    fn bad_copies(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("settings.json.bad-"))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn one_bad_template_drops_only_that_template() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let raw = r#"{"onboarded":true,"templates":[
            {"id":"u-1","name":"A","instructions":"a"},
            {"id":"u-2","name":"B","instructions":"b","processes":"slack"},
            {"id":"u-3","name":"C","instructions":"c"}]}"#;
        std::fs::write(&p, raw).unwrap();
        let s = Settings::load_from(&p);
        let ids: Vec<&str> = s.templates.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["u-1", "u-3"]);
        assert!(s.onboarded);
        // Written back (any save): the two good ones stay on disk.
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p).templates.len(), 2);
        // The original, with the dropped template, was kept once.
        let copies = bad_copies(dir.path());
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), raw);
    }

    #[test]
    fn a_bad_nested_field_defaults_only_that_field() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(
            &p,
            r#"{"onboarded":true,
                "model_urls":{"asr_gguf":"D:/m/asr.gguf","server_dir":7},
                "license":{"accepted_at":"yesterday","license_sha256":"abc"}}"#,
        )
        .unwrap();
        let s = Settings::load_from(&p);
        assert!(s.onboarded);
        assert_eq!(s.model_urls.asr_gguf, "D:/m/asr.gguf");
        assert_eq!(s.model_urls.server_dir, ModelUrls::default().server_dir);
        let lic = s.license.expect("license kept");
        assert_eq!((lic.accepted_at, lic.license_sha256.as_str()), (0, "abc"));
    }

    #[test]
    fn unreadable_files_are_kept_before_defaults_are_used() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        // Truncated file.
        std::fs::write(&p, r#"{"onboarded":true,"hotkey":"Ctrl+Al"#).unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        assert_eq!(bad_copies(dir.path()).len(), 1);
        // Root not an object.
        std::fs::write(&p, "[1,2]").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        assert_eq!(bad_copies(dir.path()).len(), 2);
        // At most 3 copies, the newest kept.
        for i in 0..4 {
            std::fs::write(&p, format!("broken {i}")).unwrap();
            Settings::load_from(&p);
        }
        let copies = bad_copies(dir.path());
        assert_eq!(copies.len(), 3, "{copies:?}");
        assert_eq!(std::fs::read_to_string(copies.last().unwrap()).unwrap(), "broken 3");
        // A good file makes no copy.
        let before = bad_copies(dir.path());
        Settings::default().save_to(&p).unwrap();
        Settings::load_from(&p);
        assert_eq!(bad_copies(dir.path()), before);
    }

    #[test]
    fn a_notepad_bom_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut b = b"\xEF\xBB\xBF".to_vec();
        b.extend_from_slice(br#"{"onboarded":true,"hotkey":"Ctrl+Alt+K"}"#);
        std::fs::write(&p, b).unwrap();
        let s = Settings::load_from(&p);
        assert!(s.onboarded);
        assert_eq!(s.hotkey, "Ctrl+Alt+K");
        assert!(bad_copies(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_briefly_locked_file_is_read_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{"onboarded":true}"#).unwrap();
        // Another program (sync tool, antivirus) holds it without sharing.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(lock);
        });
        assert!(Settings::load_from(&p).onboarded, "locked read fell back to defaults");
        t.join().unwrap();
    }

    #[test]
    fn reply_hotkey_defaults_roundtrips_and_is_validated() {
        assert_eq!(Settings::default().reply_hotkey, "Ctrl+Alt+R");
        // Settings files from before the reply assistant get the default.
        let s: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Shift+Space","onboarded":true}"#).unwrap();
        assert_eq!(s.reply_hotkey, DEFAULT_REPLY_HOTKEY);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.reply_hotkey = "Ctrl+Alt+Q".into();
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p).reply_hotkey, "Ctrl+Alt+Q");
        s.reply_hotkey = " ".into();
        assert_eq!(s.validate().unwrap_err(), "reply_hotkey_empty");
    }

    #[test]
    fn the_old_alt_shift_r_default_is_migrated_once() {
        // Written by the first build of the reply assistant (no migration flag).
        let mut s: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Shift+Space","reply_hotkey":"Alt+Shift+R"}"#).unwrap();
        assert!(s.migrate_reply_hotkey(), "changed: must be saved");
        assert_eq!(s.reply_hotkey, "Ctrl+Alt+R");
        assert!(!s.migrate_reply_hotkey(), "only once");
        // After the migration a deliberate Alt+Shift+R stays.
        s.reply_hotkey = "Alt+Shift+R".into();
        assert!(!s.migrate_reply_hotkey());
        assert_eq!(s.reply_hotkey, "Alt+Shift+R");
        // Other values only get the flag.
        let mut o: Settings = serde_json::from_str(r#"{"reply_hotkey":"Ctrl+Alt+Q"}"#).unwrap();
        assert!(o.migrate_reply_hotkey());
        assert_eq!(o.reply_hotkey, "Ctrl+Alt+Q");
        // Never onto the dictation hotkey.
        let mut d: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Alt+R","reply_hotkey":"Alt+Shift+R"}"#).unwrap();
        d.migrate_reply_hotkey();
        assert_eq!(d.reply_hotkey, "Alt+Shift+R");
        // A fresh install needs nothing.
        assert!(!Settings::default().migrate_reply_hotkey());
    }

    #[test]
    fn settings_path_under_appdata() {
        let p = settings_path_from(Some(r"C:\Users\u\AppData\Roaming".into())).unwrap();
        assert!(p.ends_with(Path::new("vPrompt").join("settings.json")), "{}", p.display());
        assert!(settings_path_from(None).is_none());
        // The old location stays available as the migration source.
        let old = legacy_settings_path_from(Some(r"C:\Users\u\AppData\Roaming".into())).unwrap();
        assert!(old.ends_with(Path::new("vText").join("settings.json")), "{}", old.display());
        assert!(legacy_settings_path_from(None).is_none());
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

    #[test]
    fn folder_settings_default_to_none_and_roundtrip() {
        let d = Settings::default();
        assert_eq!(d.hook_dir, None);
        assert_eq!(d.models_dir, None);
        assert_eq!(d.project_dir, None);
        assert_eq!(d.local_tier_pref, LocalTierPref::Auto);
        assert!(d.autostart, "autostart is on by default");
        assert_eq!(d.close_action, CloseAction::Ask);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut s = d.clone();
        s.hook_dir = Some(r"D:\vprompt\hook".into());
        s.models_dir = Some(r"D:\vprompt\models".into());
        s.save_to(&p).unwrap();
        let l = Settings::load_from(&p);
        assert_eq!(l.hook_dir.as_deref(), Some(r"D:\vprompt\hook"));
        assert_eq!(l.models_dir.as_deref(), Some(r"D:\vprompt\models"));
    }

    #[test]
    fn close_action_state_machine() {
        assert!(CloseAction::Ask.needs_dialog());
        assert!(!CloseAction::Hide.needs_dialog());
        // Even a legacy remembered "quit" asks, so a single close click never exits.
        assert!(CloseAction::Quit.needs_dialog());
        // Hide can be remembered; Quit is never remembered.
        assert_eq!(CloseAction::remembered(CloseChoice::Hide, true), Some(CloseAction::Hide));
        assert_eq!(CloseAction::remembered(CloseChoice::Quit, true), None);
        // Not remembered: ask again next time.
        assert_eq!(CloseAction::remembered(CloseChoice::Quit, false), None);
        // Old settings files default to asking.
        let s: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Shift+Space"}"#).unwrap();
        assert_eq!(s.close_action, CloseAction::Ask);
        assert!(s.autostart);
        let s: Settings =
            serde_json::from_str(r#"{"close_action":"quit","autostart":false}"#).unwrap();
        assert_eq!(s.close_action, CloseAction::Quit);
        assert!(!s.autostart);
        // Tier preference values and the default.
        assert_eq!(s.local_tier_pref, LocalTierPref::Auto);
        let s: Settings =
            serde_json::from_str(r#"{"local_tier_pref":"gpu_small"}"#).unwrap();
        assert_eq!(s.local_tier_pref, LocalTierPref::GpuSmall);
    }

    #[test]
    fn autostart_entry_is_repaired_but_a_task_manager_disable_is_respected() {
        let want = r"C:\Program Files\vPrompt\vprompt.exe --autostart";
        // First launch: register.
        assert_eq!(autostart_fix(None, false, want, true), AutostartFix::Register);
        // Correct entry (case of the path does not matter): nothing to do.
        assert_eq!(autostart_fix(Some(want), false, want, true), AutostartFix::Keep);
        assert_eq!(autostart_fix(Some(&want.to_uppercase()), false, want, true), AutostartFix::Keep);
        // Disabled in Task Manager: never switched back on behind the user's back.
        assert_eq!(autostart_fix(Some(want), true, want, true), AutostartFix::UserDisabled);
        // The exe moved (reinstall elsewhere): the stale entry is rewritten.
        let old = r"D:\old\vprompt.exe --autostart";
        assert_eq!(autostart_fix(Some(old), false, want, true), AutostartFix::Register);
        // A dev build never rewrites the installed app's entry.
        assert_eq!(autostart_fix(Some(old), false, want, false), AutostartFix::Keep);
    }

    #[test]
    fn unfinished_onboarding_opens_even_on_an_autostart_launch() {
        // The hotkey is inert until onboarding finishes: a hidden start would
        // leave an app that ignores the hotkey with nothing on screen.
        assert!(show_window_at_start(false, true, false));
        assert!(show_window_at_start(false, false, false));
        // Set up: an autostart launch stays in the tray, a manual one too.
        assert!(!show_window_at_start(true, true, false));
        assert!(!show_window_at_start(true, false, false));
        // Hotkey taken: shown on a manual launch only (tray tooltip otherwise).
        assert!(show_window_at_start(true, false, true));
        assert!(!show_window_at_start(true, true, true));
    }

    #[test]
    fn start_hidden_reads_the_autostart_flag() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(start_hidden(&args(&["vprompt.exe", "--autostart"])));
        assert!(!start_hidden(&args(&["vprompt.exe"])));
        assert!(!start_hidden(&args(&["vprompt.exe", "--autostart=1"])));
        assert!(autostart_supported(false));
        assert!(!autostart_supported(true));
    }

    fn tpl(id: &str, name: &str, instructions: &str) -> CustomTemplate {
        CustomTemplate {
            id: id.into(),
            name: name.into(),
            instructions: instructions.into(),
            processes: vec!["Slack.exe".into()],
            title_keywords: vec!["Jira".into()],
            lang: "auto".into(),
        }
    }

    #[test]
    fn custom_templates_roundtrip_and_old_files_have_none() {
        let s: Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Shift+Space"}"#).unwrap();
        assert!(s.templates.is_empty());
        // A template saved without a language is "auto".
        let s: Settings =
            serde_json::from_str(r#"{"templates":[{"id":"u-1","name":"Slack","instructions":"short"}]}"#).unwrap();
        assert_eq!(s.templates[0].lang, "auto");
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut s = Settings::default();
        s.templates = vec![tpl("u-1", "Slack", "一条简短的消息")];
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let rules = s.template_rules();
        assert_eq!(rules[0].id, "u-1");
        assert_eq!(rules[0].processes, vec!["Slack.exe".to_string()]);
        assert_eq!(rules[0].title_keywords, vec!["Jira".to_string()]);
    }

    #[test]
    fn custom_templates_are_validated() {
        let ok = |t: Vec<CustomTemplate>| {
            let mut s = Settings::default();
            s.templates = t;
            s.validate()
        };
        assert!(ok(vec![tpl("u-1", "Slack", "short")]).is_ok());
        assert_eq!(ok(vec![tpl("u-1", "  ", "short")]).unwrap_err(), "template_name_empty: 0");
        assert_eq!(
            ok(vec![tpl("u-1", "a", "x"), tpl("u-2", "b", " 
 ")]).unwrap_err(),
            "template_instructions_empty: 1"
        );
        let mut bad_lang = tpl("u-1", "a", "x");
        bad_lang.lang = "fr".into();
        assert_eq!(ok(vec![bad_lang]).unwrap_err(), "template_lang_invalid: 0");
        // Ids: present, unique, never a built-in.
        assert_eq!(ok(vec![tpl("", "a", "x")]).unwrap_err(), "template_id_invalid: 0");
        assert_eq!(ok(vec![tpl("email", "a", "x")]).unwrap_err(), "template_id_invalid: 0");
        assert_eq!(ok(vec![tpl("u-1", "a", "x"), tpl("u-1", "b", "y")]).unwrap_err(), "template_id_invalid: 1");
        // Title keywords apply to any window: at least 3 characters.
        let mut short = tpl("u-1", "a", "x");
        short.title_keywords = vec!["Jira".into(), "ab".into()];
        assert_eq!(ok(vec![short]).unwrap_err(), "template_keyword_short: 0");
        let mut cjk = tpl("u-1", "a", "x");
        cjk.title_keywords = vec!["周报会".into()];
        assert!(ok(vec![cjk]).is_ok());
    }

    #[test]
    fn chosen_folder_is_created_and_checked_writable() {
        let dir = tempfile::tempdir().unwrap();
        let made = dir.path().join("nested").join("models");
        assert!(ensure_dir_writable(&made).is_ok());
        assert!(made.is_dir());

        // A file is not a folder.
        let file = dir.path().join("plain.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(ensure_dir_writable(&file).unwrap_err(), "folder_is_file");

        // A path under a file cannot be created.
        let bad = file.join("sub");
        assert!(ensure_dir_writable(&bad).unwrap_err().starts_with("folder_create_failed"));
    }
}

#[cfg(test)]
mod overlay_pos_tests {
    use super::*;
    use crate::overlay::OverlayKind;

    #[test]
    fn old_settings_without_overlay_positions_still_load() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        std::fs::write(&p, r#"{"mode":"local","hotkey":"Ctrl+Shift+Space"}"#).unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.overlay_pos, None);
        assert_eq!(s.reply_overlay_pos, None);
    }

    #[test]
    fn set_overlay_pos_only_touches_its_own_slot() {
        let mut s = Settings::default();
        s.set_overlay_pos(OverlayKind::Reply, Some((10, 20)));
        assert_eq!(s.reply_overlay_pos, Some((10, 20)));
        assert_eq!(s.overlay_pos, None);
        s.set_overlay_pos(OverlayKind::Dictation, Some((1, 2)));
        assert_eq!(s.overlay_pos, Some((1, 2)));
    }
}

/// The overlay slot of an `OverlayKind`.
impl Settings {
    pub fn set_overlay_pos(&mut self, kind: crate::overlay::OverlayKind, pos: Option<(i32, i32)>) {
        match kind {
            crate::overlay::OverlayKind::Dictation => self.overlay_pos = pos,
            crate::overlay::OverlayKind::Reply => self.reply_overlay_pos = pos,
        }
    }
}
