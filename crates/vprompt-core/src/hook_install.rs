//! Merge/remove vPrompt hooks in Claude Code's settings.json.

use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const TAG: &str = "# vprompt";
/// Tag written by the pre-rename releases. Still recognised so an old
/// registration is replaced instead of duplicated after the update.
const LEGACY_TAG: &str = "# vtext";
const EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

fn command_for(hook_exe: &Path) -> String {
    format!("\"{}\" {TAG}", hook_exe.display())
}

fn is_ours(cmd: &Value) -> bool {
    cmd.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains(TAG) || c.contains(LEGACY_TAG))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Load settings; a missing file yields an empty object, invalid JSON is an error.
fn load(path: &Path) -> io::Result<Option<Value>> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| invalid(format!("{} is not valid JSON: {e}", path.display())))?;
    if !v.is_object() {
        return Err(invalid(format!("{} is not a JSON object", path.display())));
    }
    Ok(Some(v))
}

fn save(path: &Path, v: &Value) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(d) = dir {
        fs::create_dir_all(d)?;
    }
    let mut tmp: PathBuf = path.as_os_str().to_owned().into();
    tmp.set_extension("json.vprompt-tmp");
    let mut text = serde_json::to_string_pretty(v).map_err(io::Error::other)?;
    text.push('\n');
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Remove our hook commands from every event; drops entries/events left empty.
fn strip_ours(root: &mut Map<String, Value>) {
    let Some(Value::Object(hooks)) = root.get_mut("hooks") else {
        return;
    };
    for ev in EVENTS {
        let Some(Value::Array(entries)) = hooks.get_mut(ev) else {
            continue;
        };
        for entry in entries.iter_mut() {
            if let Some(Value::Array(inner)) = entry.get_mut("hooks") {
                inner.retain(|h| !is_ours(h));
            }
        }
        // Drop only entries we emptied; leave foreign empty ones alone.
        let mut changed = false;
        entries.retain(|e| {
            let emptied = matches!(e.get("hooks"), Some(Value::Array(a)) if a.is_empty());
            changed |= emptied;
            !emptied
        });
        if changed && entries.is_empty() {
            hooks.remove(ev);
        }
    }
}

pub fn install_hooks(settings_json: &Path, hook_exe: &Path) -> io::Result<()> {
    let existing = load(settings_json)?;
    if existing.is_some() {
        let mut bak: PathBuf = settings_json.as_os_str().to_owned().into();
        bak.set_extension("json.vprompt-backup");
        if !bak.exists() {
            fs::copy(settings_json, &bak)?;
        }
    }
    let mut v = existing.unwrap_or_else(|| json!({}));
    let root = v.as_object_mut().expect("checked object");
    strip_ours(root);
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid("\"hooks\" is not an object".into()))?;
    let cmd = command_for(hook_exe);
    for ev in EVENTS {
        let list = hooks
            .entry(ev)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| invalid(format!("hooks.{ev} is not an array")))?;
        list.push(json!({"hooks": [{"type": "command", "command": cmd}]}));
    }
    save(settings_json, &v)
}

pub fn uninstall_hooks(settings_json: &Path) -> io::Result<()> {
    let Some(mut v) = load(settings_json)? else {
        return Ok(());
    };
    strip_ours(v.as_object_mut().expect("checked object"));
    save(settings_json, &v)
}

/// Moves an existing hook registration from `old_exe` to `new_exe` (the hook
/// folder changed). Does nothing when the old path is not registered or the
/// paths are equal. The new executable must exist, so Claude Code never points
/// at a missing file; on error the old registration is left untouched (the
/// write is atomic). Returns whether a re-registration happened.
pub fn reregister_hooks(settings_json: &Path, old_exe: &Path, new_exe: &Path) -> io::Result<bool> {
    if old_exe == new_exe || !hooks_installed(settings_json, old_exe) {
        return Ok(false);
    }
    if !new_exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("hook executable missing: {}", new_exe.display()),
        ));
    }
    install_hooks(settings_json, new_exe)?;
    Ok(true)
}

/// Silent startup helper: installs when the registration is missing or broken,
/// does nothing when it is already correct. Idempotent; an invalid settings
/// file is an error (the caller logs it and keeps starting normally).
pub fn ensure_installed(settings_json: &Path, hook_exe: &Path) -> io::Result<bool> {
    if hooks_installed(settings_json, hook_exe) {
        return Ok(false);
    }
    install_hooks(settings_json, hook_exe)?;
    Ok(true)
}

pub fn hooks_installed(settings_json: &Path, hook_exe: &Path) -> bool {
    let Ok(Some(v)) = load(settings_json) else {
        return false;
    };
    let want = command_for(hook_exe);
    EVENTS.iter().all(|ev| {
        v["hooks"][ev].as_array().is_some_and(|a| {
            a.iter().any(|e| {
                e["hooks"]
                    .as_array()
                    .is_some_and(|h| h.iter().any(|c| c["command"].as_str() == Some(&want)))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_exe(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut b = b"MZ".to_vec();
        b.extend(std::iter::repeat_n(1u8, 200));
        std::fs::write(p, b).unwrap();
    }

    #[test]
    fn reregister_moves_hooks_to_the_new_folder() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join(".claude").join("settings.json");
        let old = d.path().join("old").join("vprompt-hook.exe");
        let new = d.path().join("new").join("vprompt-hook.exe");
        fake_exe(&old);
        fake_exe(&new);
        install_hooks(&settings, &old).unwrap();
        assert!(hooks_installed(&settings, &old));

        assert!(reregister_hooks(&settings, &old, &new).unwrap());
        assert!(hooks_installed(&settings, &new));
        assert!(!hooks_installed(&settings, &old));
        let raw = std::fs::read_to_string(&settings).unwrap();
        // Compare as JSON-escaped strings (backslashes are escaped on Windows)
        // so the temp dir's own name cannot collide with "old"/"new".
        let esc = |p: &Path| {
            let q = serde_json::to_string(&p.display().to_string()).unwrap();
            q[1..q.len() - 1].to_string()
        };
        assert!(raw.contains(&esc(&new)), "{raw}");
        assert!(!raw.contains(&esc(&old)), "{raw}");
        // Other settings keys survive.
        assert!(raw.contains("\"hooks\""), "{raw}");

        // Not installed for the old path: nothing to do.
        assert!(!reregister_hooks(&settings, &old, &new).unwrap());
        assert!(!reregister_hooks(&settings, &new, &new).unwrap());
    }

    #[test]
    fn a_legacy_vtext_registration_is_replaced_not_duplicated() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join("settings.json");
        let old = d.path().join("old").join("vtext-hook.exe");
        let new = d.path().join("new").join("vprompt-hook.exe");
        fake_exe(&old);
        fake_exe(&new);
        // What a pre-rename release wrote: old path, old `# vtext` tag.
        let legacy = format!("\"{}\" # vtext", old.display());
        fs::write(
            &settings,
            json!({"hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": legacy}]}],
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": legacy}]}],
            }})
            .to_string(),
        )
        .unwrap();
        assert!(!hooks_installed(&settings, &new));

        assert!(ensure_installed(&settings, &new).unwrap());
        assert!(hooks_installed(&settings, &new));
        let raw = fs::read_to_string(&settings).unwrap();
        assert!(!raw.contains("# vtext"), "old tag left behind: {raw}");
        assert!(!raw.contains("vtext-hook"), "old path left behind: {raw}");
        assert!(raw.contains("# vprompt"), "{raw}");
        // Exactly one registration per event: the old one was replaced.
        assert_eq!(hook_count(&settings, "SessionStart"), 1);
        assert_eq!(hook_count(&settings, "UserPromptSubmit"), 1);
    }

    #[test]
    fn uninstall_also_removes_a_legacy_registration() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join("settings.json");
        let legacy = format!("\"{}\" # vtext", d.path().join("vtext-hook.exe").display());
        fs::write(
            &settings,
            json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": legacy}]}]}})
                .to_string(),
        )
        .unwrap();
        uninstall_hooks(&settings).unwrap();
        let raw = fs::read_to_string(&settings).unwrap();
        assert!(!raw.contains("# vtext"), "{raw}");
    }

    fn hook_count(settings: &Path, ev: &str) -> usize {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(settings).unwrap()).unwrap();
        v["hooks"][ev].as_array().unwrap().iter().map(|e| e["hooks"].as_array().unwrap().len()).sum()
    }

    #[test]
    fn ensure_installed_runs_once_and_heals_a_broken_registration() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join("settings.json");
        let exe = d.path().join("vprompt-hook.exe");
        fake_exe(&exe);
        assert!(ensure_installed(&settings, &exe).unwrap(), "first start installs");
        assert!(hooks_installed(&settings, &exe));
        assert_eq!(hook_count(&settings, "SessionStart"), 1);
        assert_eq!(hook_count(&settings, "UserPromptSubmit"), 1);
        // Second start: already correct, no rewrite.
        let before = std::fs::metadata(&settings).unwrap().modified().unwrap();
        assert!(!ensure_installed(&settings, &exe).unwrap());
        assert_eq!(std::fs::metadata(&settings).unwrap().modified().unwrap(), before);

        // Break one event; the next start heals it without duplicating.
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        v.as_object_mut().unwrap().get_mut("hooks").unwrap().as_object_mut().unwrap().remove("UserPromptSubmit");
        std::fs::write(&settings, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        assert!(!hooks_installed(&settings, &exe));
        assert!(ensure_installed(&settings, &exe).unwrap(), "broken registration is healed");
        assert!(hooks_installed(&settings, &exe));
        assert_eq!(hook_count(&settings, "SessionStart"), 1);
        assert_eq!(hook_count(&settings, "UserPromptSubmit"), 1);
    }

    #[test]
    fn ensure_installed_failure_does_not_touch_a_broken_config() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join("settings.json");
        let exe = d.path().join("vprompt-hook.exe");
        fake_exe(&exe);
        std::fs::write(&settings, "{not json").unwrap();
        assert!(ensure_installed(&settings, &exe).is_err());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{not json");
    }

    #[test]
    fn reregister_keeps_the_old_registration_when_the_new_exe_is_missing() {
        let d = tempfile::tempdir().unwrap();
        let settings = d.path().join("settings.json");
        let old = d.path().join("old").join("vprompt-hook.exe");
        let missing = d.path().join("missing").join("vprompt-hook.exe");
        fake_exe(&old);
        install_hooks(&settings, &old).unwrap();
        let before = std::fs::read_to_string(&settings).unwrap();

        let e = reregister_hooks(&settings, &old, &missing).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        // The old registration is untouched: Claude Code still points at a real file.
        assert!(hooks_installed(&settings, &old));
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
    }
}
