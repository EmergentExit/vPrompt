//! Merge/remove vText hooks in Claude Code's settings.json.

use serde_json::{Map, Value, json};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const TAG: &str = "# vtext";
const EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

fn command_for(hook_exe: &Path) -> String {
    format!("\"{}\" {TAG}", hook_exe.display())
}

fn is_ours(cmd: &Value) -> bool {
    cmd.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains(TAG))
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
    tmp.set_extension("json.vtext-tmp");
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
        bak.set_extension("json.vtext-backup");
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
