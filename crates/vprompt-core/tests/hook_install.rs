use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use vprompt_core::hook_install::{hooks_installed, install_hooks, uninstall_hooks};

const EXE: &str = r"C:\Apps\vPrompt\vprompt-hook.exe";

fn exe() -> PathBuf {
    PathBuf::from(EXE)
}

fn read(p: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}

fn ours(v: &Value, event: &str) -> usize {
    v["hooks"][event]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|e| e.to_string().contains("# vprompt"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn install_merges_without_touching_other_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    let other = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "other.sh"}]});
    let other_ss = json!({"hooks": [{"type": "command", "command": "keep.sh"}]});
    let orig = json!({
        "model": "opus",
        "hooks": {"PreToolUse": [other.clone()], "SessionStart": [other_ss.clone()]},
        "zzz": 1
    });
    fs::write(&p, orig.to_string()).unwrap();
    install_hooks(&p, &exe()).unwrap();
    let v = read(&p);
    assert_eq!(v["model"], "opus");
    assert_eq!(v["zzz"], 1);
    assert_eq!(v["hooks"]["PreToolUse"], json!([other]));
    assert_eq!(v["hooks"]["SessionStart"][0], other_ss);
    assert_eq!(ours(&v, "SessionStart"), 1);
    assert_eq!(ours(&v, "UserPromptSubmit"), 1);
    let e = &v["hooks"]["UserPromptSubmit"][0];
    assert!(e.get("matcher").is_none());
    assert_eq!(e["hooks"][0]["type"], "command");
    assert_eq!(
        e["hooks"][0]["command"],
        format!("\"{EXE}\" # vprompt").as_str()
    );
    // key order preserved
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["model", "hooks", "zzz"]);
    assert!(hooks_installed(&p, &exe()));
}

#[test]
fn install_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    install_hooks(&p, &exe()).unwrap();
    install_hooks(&p, &exe()).unwrap();
    let v = read(&p);
    assert_eq!(v["hooks"]["SessionStart"].as_array().unwrap().len(), 1);
    assert_eq!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 1);
}

#[test]
fn uninstall_removes_only_ours() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    let other_ss = json!({"hooks": [{"type": "command", "command": "keep.sh"}]});
    fs::write(&p, json!({"hooks": {"SessionStart": [other_ss.clone()]}}).to_string()).unwrap();
    install_hooks(&p, &exe()).unwrap();
    uninstall_hooks(&p).unwrap();
    let v = read(&p);
    assert_eq!(v["hooks"]["SessionStart"], json!([other_ss]));
    assert_eq!(ours(&v, "UserPromptSubmit"), 0);
    assert!(!hooks_installed(&p, &exe()));
}

#[test]
fn missing_file_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("sub").join("settings.json");
    assert!(!hooks_installed(&p, &exe()));
    install_hooks(&p, &exe()).unwrap();
    assert!(p.exists());
    assert!(hooks_installed(&p, &exe()));
    assert!(!dir.path().join("sub").join("settings.json.vprompt-backup").exists());
}

#[test]
fn backup_written_once() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    let bak = dir.path().join("settings.json.vprompt-backup");
    fs::write(&p, r#"{"a": 1}"#).unwrap();
    install_hooks(&p, &exe()).unwrap();
    assert_eq!(fs::read_to_string(&bak).unwrap(), r#"{"a": 1}"#);
    install_hooks(&p, Path::new(r"C:\other\vprompt-hook.exe")).unwrap();
    assert_eq!(fs::read_to_string(&bak).unwrap(), r#"{"a": 1}"#);
}

#[test]
fn invalid_json_errors_and_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    fs::write(&p, "{ not json").unwrap();
    assert!(install_hooks(&p, &exe()).is_err());
    assert!(uninstall_hooks(&p).is_err());
    assert_eq!(fs::read_to_string(&p).unwrap(), "{ not json");
}

#[test]
fn install_replaces_stale_path() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("settings.json");
    install_hooks(&p, Path::new(r"C:\old\vprompt-hook.exe")).unwrap();
    install_hooks(&p, &exe()).unwrap();
    let v = read(&p);
    assert_eq!(ours(&v, "SessionStart"), 1);
    assert!(hooks_installed(&p, &exe()));
    assert!(!hooks_installed(&p, Path::new(r"C:\old\vprompt-hook.exe")));
}
