//! One-time, best-effort migration from the old vText layout to vPrompt.
//!
//! Runs at startup before settings are loaded. Every step is idempotent and a
//! failure is logged, never fatal. Model files can be tens of GB, so they are
//! only ever renamed on the same volume — never copied. When a rename is not
//! possible the files stay where they are and the stored path is rewritten.

use std::io;
use std::path::{Path, PathBuf};

use crate::platform::{Credentials, PlatformError};
use crate::settings::{Settings, legacy_settings_path_from, settings_path_from};

pub const OLD_DIR: &str = "vText";
pub const NEW_DIR: &str = "vPrompt";
/// Windows Credential Manager service names.
pub const OLD_CREDENTIAL_SERVICE: &str = "vText";
pub const NEW_CREDENTIAL_SERVICE: &str = "vPrompt";

/// Old and new locations. Plain fields keep the decisions testable without the
/// real APPDATA/LOCALAPPDATA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub old_settings: PathBuf,
    pub new_settings: PathBuf,
    pub old_root: PathBuf,
    pub new_root: PathBuf,
}

impl Paths {
    /// Production locations, or None when an explicit settings override is in
    /// use (dev/tests): silently migrating real user data then would be wrong.
    pub fn from_env() -> Option<Self> {
        if std::env::var_os("VPROMPT_SETTINGS").is_some()
            || std::env::var_os("VTEXT_SETTINGS").is_some()
        {
            return None;
        }
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        let local = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(Self {
            old_settings: legacy_settings_path_from(Some(appdata.clone()))?,
            new_settings: settings_path_from(Some(appdata))?,
            old_root: PathBuf::from(&local).join(OLD_DIR),
            new_root: PathBuf::from(local).join(NEW_DIR),
        })
    }
}

/// What happened; returned for logging and asserted by the tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub settings_moved: bool,
    pub key_migrated: bool,
    pub bin_moved: bool,
    pub models_moved: bool,
    /// Set when models stayed in the old folder and the setting was rewritten.
    pub models_kept_at: Option<PathBuf>,
}

/// Moves a directory. `RenameMover` is the production implementation: a rename
/// is cheap on the same volume and fails (without copying) across volumes.
pub trait DirMover {
    fn move_dir(&self, from: &Path, to: &Path) -> io::Result<()>;
}

pub struct RenameMover;

impl DirMover for RenameMover {
    fn move_dir(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
}

/// `<path>.migrated`, e.g. `settings.json.migrated`.
fn migrated_copy(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".migrated");
    PathBuf::from(s)
}

/// Step 1: move the old settings file to the new location and keep a
/// `<old>.migrated` copy. No-op when the new file already exists or the old one
/// is absent. Returns whether it moved.
pub fn move_settings(old: &Path, new: &Path) -> io::Result<bool> {
    if new.exists() || !old.is_file() {
        return Ok(false);
    }
    let bytes = std::fs::read(old)?;
    if let Some(dir) = new.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(migrated_copy(old), &bytes)?;
    if std::fs::rename(old, new).is_err() {
        // Different volume or a locked file: write the new copy, then clear old.
        std::fs::write(new, &bytes)?;
        std::fs::remove_file(old)?;
    }
    Ok(true)
}

/// Step 3: copy the API key to the new credential entry, then delete the old
/// one. The key is never logged. A key already present in the new store wins.
pub fn migrate_key(old: &dyn Credentials, new: &dyn Credentials) -> Result<bool, PlatformError> {
    let Some(key) = old.get()? else { return Ok(false) };
    if new.get()?.is_none() {
        new.set(&key)?;
    }
    old.delete()?;
    Ok(true)
}

/// True when a stored setting is exactly `path` (Windows paths are
/// case-insensitive; separators are compared as written).
fn path_eq(value: &str, path: &Path) -> bool {
    value.trim().eq_ignore_ascii_case(&path.to_string_lossy())
}

/// Step 2: move `bin` and the default `models` folder to the new root. A
/// user-chosen folder is never touched. When a move fails the files stay where
/// they are and (for models) the stored path is rewritten to the old location.
pub fn migrate_data_root(
    paths: &Paths,
    settings: &mut Settings,
    mover: &dyn DirMover,
    log: &dyn Fn(&str),
) -> Report {
    let mut report = Report::default();
    let old_bin = paths.old_root.join("bin");
    let new_bin = paths.new_root.join("bin");
    let old_models = paths.old_root.join("models");
    let new_models = paths.new_root.join("models");

    if old_bin.is_dir() || old_models.is_dir() {
        // The parent of a rename target must exist.
        let _ = std::fs::create_dir_all(&paths.new_root);
    }

    if old_bin.is_dir() && !new_bin.exists() {
        match mover.move_dir(&old_bin, &new_bin) {
            Ok(()) => {
                report.bin_moved = true;
                log(&format!(
                    "migration: moved hook folder {} -> {}",
                    old_bin.display(),
                    new_bin.display()
                ));
                // An explicit setting that pointed at the old default follows
                // the move; None already resolves to the new default.
                if settings.hook_dir.as_deref().is_some_and(|s| path_eq(s, &old_bin)) {
                    settings.hook_dir = None;
                }
            }
            Err(e) => log(&format!(
                "migration: hook folder stays at {}: {e}",
                old_bin.display()
            )),
        }
    }

    // Only the implicit default is migrated. An explicit models_dir is the
    // user's choice (and is also what a previous run writes when the files had
    // to stay), so the second run is a no-op.
    let uses_default_models =
        settings.models_dir.as_deref().map_or(true, |s| s.trim().is_empty());
    if uses_default_models && old_models.is_dir() && !new_models.exists() {
        match mover.move_dir(&old_models, &new_models) {
            Ok(()) => {
                report.models_moved = true;
                settings.models_dir = None;
                log(&format!(
                    "migration: moved models {} -> {}",
                    old_models.display(),
                    new_models.display()
                ));
            }
            Err(e) => {
                // Never copy tens of GB: keep the files and point at them.
                settings.models_dir = Some(old_models.display().to_string());
                report.models_kept_at = Some(old_models.clone());
                log(&format!(
                    "migration: models stay at {} (not copied); stored path rewritten: {e}",
                    old_models.display()
                ));
            }
        }
    }

    report
}

/// Runs every migration step once at startup. Safe to call on every start.
pub fn run() {
    #[cfg(windows)]
    run_platform();
}

#[cfg(windows)]
fn run_platform() {
    let Some(paths) = Paths::from_env() else { return };
    let log = |m: &str| crate::logging::info(m);

    match move_settings(&paths.old_settings, &paths.new_settings) {
        Ok(true) => log("migration: settings moved to %APPDATA%\\vPrompt\\settings.json (old file kept as .migrated)"),
        Ok(false) => {}
        Err(e) => crate::logging::warn(&format!("migration: settings not moved: {e}")),
    }

    let old_creds = crate::platform::windows::credentials::WinCredentials::with_service(
        OLD_CREDENTIAL_SERVICE,
    );
    let new_creds = crate::platform::windows::credentials::WinCredentials::with_service(
        NEW_CREDENTIAL_SERVICE,
    );
    match migrate_key(&old_creds, &new_creds) {
        Ok(true) => log("migration: API key moved to the vPrompt credential entry"),
        Ok(false) => {}
        Err(e) => crate::logging::warn(&format!("migration: API key not moved: {e}")),
    }

    // Rewriting the stored models path must be persisted.
    let mut settings = Settings::load_from(&paths.new_settings);
    let before = settings.clone();
    let report = migrate_data_root(&paths, &mut settings, &RenameMover, &log);
    if settings != before {
        if let Err(e) = settings.save_to(&paths.new_settings) {
            crate::logging::warn(&format!("migration: rewritten settings not saved: {e}"));
        }
    }
    let _ = report;

    match crate::platform::windows::autostart::remove_legacy_entry() {
        Ok(true) => log("migration: removed the old vText autostart entry"),
        Ok(false) => {}
        Err(e) => crate::logging::warn(&format!("migration: old autostart entry not removed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::platform::Result;

    struct FakeCreds(Mutex<Option<String>>);

    impl FakeCreds {
        fn new(key: Option<&str>) -> Self {
            Self(Mutex::new(key.map(str::to_string)))
        }
        fn peek(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Credentials for FakeCreds {
        fn get(&self) -> Result<Option<String>> {
            Ok(self.peek())
        }
        fn set(&self, key: &str) -> Result<()> {
            *self.0.lock().unwrap() = Some(key.to_string());
            Ok(())
        }
        fn delete(&self) -> Result<()> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    /// Simulates a cross-volume move: the rename fails and nothing is copied.
    struct FailingMover;

    impl DirMover for FailingMover {
        fn move_dir(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "different volume"))
        }
    }

    fn paths(d: &Path) -> Paths {
        Paths {
            old_settings: d.join("roaming").join("vText").join("settings.json"),
            new_settings: d.join("roaming").join("vPrompt").join("settings.json"),
            old_root: d.join("local").join("vText"),
            new_root: d.join("local").join("vPrompt"),
        }
    }

    fn seed(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn settings_are_moved_once_and_a_migrated_copy_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        seed(&p.old_settings, r#"{"mode":"local"}"#);

        assert!(move_settings(&p.old_settings, &p.new_settings).unwrap());
        assert!(!p.old_settings.exists(), "the old file is moved, not left behind");
        assert_eq!(std::fs::read_to_string(&p.new_settings).unwrap(), r#"{"mode":"local"}"#);
        let copy = p.old_settings.with_file_name("settings.json.migrated");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), r#"{"mode":"local"}"#);

        // Second run: the new file exists, nothing changes.
        assert!(!move_settings(&p.old_settings, &p.new_settings).unwrap());
        assert_eq!(std::fs::read_to_string(&p.new_settings).unwrap(), r#"{"mode":"local"}"#);
    }

    #[test]
    fn an_existing_new_settings_file_is_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        seed(&p.old_settings, "old");
        seed(&p.new_settings, "new");
        assert!(!move_settings(&p.old_settings, &p.new_settings).unwrap());
        assert_eq!(std::fs::read_to_string(&p.new_settings).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&p.old_settings).unwrap(), "old");
    }

    #[test]
    fn the_api_key_is_copied_then_the_old_entry_is_deleted() {
        let old = FakeCreds::new(Some("sk-fake-123"));
        let new = FakeCreds::new(None);
        assert!(migrate_key(&old, &new).unwrap());
        assert_eq!(new.peek().as_deref(), Some("sk-fake-123"));
        assert_eq!(old.peek(), None, "the old credential entry is deleted");
        // Second run: the old entry is gone, nothing happens.
        assert!(!migrate_key(&old, &new).unwrap());
        assert_eq!(new.peek().as_deref(), Some("sk-fake-123"));
    }

    #[test]
    fn an_existing_new_key_wins_and_the_old_entry_is_still_removed() {
        let old = FakeCreds::new(Some("sk-old"));
        let new = FakeCreds::new(Some("sk-new"));
        assert!(migrate_key(&old, &new).unwrap());
        assert_eq!(new.peek().as_deref(), Some("sk-new"));
        assert_eq!(old.peek(), None);
    }

    #[test]
    fn no_old_key_is_a_no_op() {
        let old = FakeCreds::new(None);
        let new = FakeCreds::new(None);
        assert!(!migrate_key(&old, &new).unwrap());
        assert_eq!(new.peek(), None);
    }

    #[test]
    fn models_are_moved_on_the_same_volume() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        seed(&p.old_root.join("models").join("asr.gguf"), "model");
        seed(&p.old_root.join("bin").join("vtext-hook.exe"), "hook");
        let mut s = Settings::default();
        let report = migrate_data_root(&p, &mut s, &RenameMover, &|_| {});
        assert!(report.models_moved && report.bin_moved);
        assert_eq!(s.models_dir, None, "the default now resolves to the new root");
        assert!(p.new_root.join("models").join("asr.gguf").is_file());
        assert!(p.new_root.join("bin").join("vtext-hook.exe").is_file());
        assert!(!p.old_root.join("models").exists());
        assert!(!p.old_root.join("bin").exists());
    }

    #[test]
    fn models_are_left_in_place_and_the_path_is_rewritten_when_the_move_fails() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        let old_model = p.old_root.join("models").join("asr.gguf");
        seed(&old_model, "huge model");
        let mut s = Settings::default();

        let report = migrate_data_root(&p, &mut s, &FailingMover, &|_| {});
        let old_models = p.old_root.join("models");
        let old_models_str = old_models.display().to_string();
        assert!(!report.models_moved);
        assert_eq!(report.models_kept_at.as_deref(), Some(old_models.as_path()));
        assert_eq!(s.models_dir.as_deref(), Some(old_models_str.as_str()));
        assert!(old_model.is_file(), "never copied or deleted");
        assert!(!p.new_root.join("models").exists());

        // Second run: models_dir is now explicit, so nothing is attempted or changed.
        let before = s.clone();
        let report = migrate_data_root(&p, &mut s, &FailingMover, &|_| {});
        assert_eq!(s, before);
        assert_eq!(report, Report::default());
        assert!(old_model.is_file());
    }

    #[test]
    fn an_explicit_models_folder_is_never_touched() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        seed(&p.old_root.join("models").join("asr.gguf"), "model");
        let mut s = Settings::default();
        s.models_dir = Some(r"D:\my-models".into());
        let report = migrate_data_root(&p, &mut s, &RenameMover, &|_| {});
        assert!(!report.models_moved);
        assert_eq!(s.models_dir.as_deref(), Some(r"D:\my-models"));
        assert!(p.old_root.join("models").join("asr.gguf").is_file());
    }

    #[test]
    fn a_fresh_install_creates_only_the_new_layout() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        let mut s = Settings::default();
        assert!(!move_settings(&p.old_settings, &p.new_settings).unwrap());
        let report = migrate_data_root(&p, &mut s, &RenameMover, &|_| {});
        assert_eq!(report, Report::default());
        assert_eq!(s, Settings::default());
        // Nothing was created by migration.
        assert!(!p.old_root.exists());
        assert!(!p.new_root.exists());
        assert!(!p.old_settings.exists());
        assert!(!p.new_settings.exists());
    }
}
