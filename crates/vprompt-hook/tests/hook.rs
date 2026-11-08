use std::io::Write;
use std::process::{Command, Stdio};

fn run(stdin: &str, events: &std::path::Path) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_vprompt-hook"))
        .env("VPROMPT_EVENTS", events)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn hook_binary_appends_event() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("sub").join("events.jsonl");
    let input = r#"{"session_id":"s1","transcript_path":"C:\\t\\s1.jsonl","cwd":"C:\\p","hook_event_name":"UserPromptSubmit","prompt":"hi","permission_mode":"default"}"#;
    let out = run(input, &events);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    let text = std::fs::read_to_string(&events).unwrap();
    assert_eq!(text.lines().count(), 1);
    let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(v["agent"], "claude");
    assert_eq!(v["kind"], "user_prompt");
    assert_eq!(v["session_id"], "s1");
    assert_eq!(v["cwd"], "C:\\p");
    assert!(v["ts"].as_u64().unwrap() > 1_700_000_000);
}

#[test]
fn hook_ignores_unknown_and_malformed() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    for input in [r#"{"session_id":"s","hook_event_name":"Stop"}"#, "not json", ""] {
        let out = run(input, &events);
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
    }
    assert!(!events.exists());
}

fn session_start(source: Option<&str>) -> String {
    let src = source.map(|s| format!(r#","source":"{s}""#)).unwrap_or_default();
    format!(r#"{{"session_id":"s2","transcript_path":"C:\\t\\s2.jsonl","cwd":"C:\\p","hook_event_name":"SessionStart"{src}}}"#)
}

#[test]
fn hook_counts_only_user_side_session_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    // Auto-compaction and unknown sources are not the user's doing.
    for src in [Some("compact"), Some("other"), None] {
        let out = run(&session_start(src), &events);
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
    }
    assert!(!events.exists(), "compact SessionStart was recorded");
    for src in ["startup", "resume", "clear"] {
        assert!(run(&session_start(Some(src)), &events).status.success());
    }
    let text = std::fs::read_to_string(&events).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(text.lines().all(|l| l.contains(r#""kind":"session_start""#)));
}
