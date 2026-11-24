use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vprompt_core::context::codex::{codex_meta, read_codex_session};
use vprompt_core::context::current::{codex_home_from, list_sessions, pick_current};
use vprompt_core::context::events::{AgentEvent, append_event, events_path_from};

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn ev(kind: &str, sid: &str, tp: &Path, ts: u64) -> AgentEvent {
    AgentEvent {
        agent: "claude".into(),
        kind: kind.into(),
        session_id: sid.into(),
        transcript_path: tp.to_string_lossy().into_owned(),
        cwd: "C:\\proj\\demo".into(),
        ts,
    }
}

fn claude_transcript(dir: &Path, name: &str, first_msg: &str) -> PathBuf {
    let p = dir.join(name);
    let row = serde_json::json!({"type":"user","cwd":"C:\\proj\\demo","message":{"role":"user","content":first_msg}});
    fs::write(&p, format!("{row}\n")).unwrap();
    p
}

#[test]
fn two_sessions_same_cwd_picks_last_user_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let a = claude_transcript(tmp.path(), "a.jsonl", "fix the login bug");
    let b = claude_transcript(tmp.path(), "b.jsonl", "write docs");
    let events = tmp.path().join("events.jsonl");
    append_event(&events, &ev("session_start", "A", &a, 10)).unwrap();
    append_event(&events, &ev("user_prompt", "A", &a, 100)).unwrap();
    append_event(&events, &ev("session_start", "B", &b, 50)).unwrap();
    // B's transcript is modified later (agent busy) - must not matter.
    fs::write(&b, fs::read(&b).unwrap()).unwrap();

    let sessions = list_sessions(&events, &tmp.path().join("nocodex"), at(300));
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].session_id, "A");
    assert_eq!(sessions[0].last_user_ts, at(100));
    assert_eq!(sessions[0].label, "demo fix the login bug");
    assert_eq!(pick_current(&sessions, None, at(300)).unwrap().session_id, "A");
}

#[test]
fn old_sessions_are_dropped_and_label_falls_back_to_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("events.jsonl");
    let gone = tmp.path().join("missing.jsonl");
    append_event(&events, &ev("user_prompt", "OLD", &gone, 10)).unwrap();
    append_event(&events, &ev("user_prompt", "NEW", &gone, 100_000)).unwrap();
    let s = list_sessions(&events, &tmp.path().join("nocodex"), at(100_000 + 3600));
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].session_id, "NEW");
    assert_eq!(s[0].label, "demo");
}

#[test]
fn manual_pick_wins_for_10_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let a = claude_transcript(tmp.path(), "a.jsonl", "x");
    let b = claude_transcript(tmp.path(), "b.jsonl", "y");
    let events = tmp.path().join("events.jsonl");
    append_event(&events, &ev("user_prompt", "A", &a, 1000)).unwrap();
    append_event(&events, &ev("user_prompt", "B", &b, 900)).unwrap();
    let s = list_sessions(&events, &tmp.path().join("nocodex"), at(1100));
    let manual = Some(("B".to_string(), at(1000)));
    assert_eq!(pick_current(&s, manual.clone(), at(1000 + 9 * 60)).unwrap().session_id, "B");
    assert_eq!(pick_current(&s, manual, at(1000 + 11 * 60)).unwrap().session_id, "A");
    assert!(pick_current(&[], None, at(0)).is_none());
}

fn write_codex(home: &Path, ymd: (&str, &str, &str), id: &str, cwd: &str) -> PathBuf {
    let dir = home.join("sessions").join(ymd.0).join(ymd.1).join(ymd.2);
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("rollout-2026-11-07T10-00-00-{id}.jsonl"));
    let rows = [
        serde_json::json!({"timestamp":"2026-11-07T10:00:00.000Z","type":"session_meta","payload":{"id":id,"timestamp":"2026-11-07T10:00:00.000Z","cwd":cwd,"originator":"codex_cli_rs","cli_version":"0.1.0"}}),
        serde_json::json!({"timestamp":"2026-11-07T10:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>x</cwd>\n</environment_context>"}]}}),
        serde_json::json!({"timestamp":"2026-11-07T10:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"add a retry to `fetch_all`"}]}}),
        serde_json::json!({"timestamp":"2026-11-07T10:00:03.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done, see `fetch_all` in `net.rs`."}]}}),
        serde_json::json!({"timestamp":"2026-11-07T10:00:04.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"now add tests"}]}}),
    ];
    let mut f = fs::File::create(&p).unwrap();
    for r in rows {
        writeln!(f, "{r}").unwrap();
    }
    p
}

#[test]
fn codex_session_user_messages_and_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let p = write_codex(tmp.path(), ("2026", "11", "07"), "abc-123", "C:\\proj\\codexy");
    let meta = codex_meta(&p).unwrap();
    assert_eq!(meta.id, "abc-123");
    assert_eq!(meta.cwd, "C:\\proj\\codexy");
    let ctx = read_codex_session(&p, 50);
    assert_eq!(ctx.last_reply, "Done, see `fetch_all` in `net.rs`.");
    assert_eq!(ctx.names, vec!["fetch_all", "net.rs"]);
    let last = ctx.recent_turns.last().unwrap();
    assert_eq!((last.role.as_str(), last.text.as_str()), ("user", "now add tests"));
    // injected environment context is not a real turn
    assert_eq!(ctx.recent_turns.len(), 3);
}

#[test]
fn codex_sessions_listed_with_last_user_ts() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("codex");
    write_codex(&home, ("2026", "11", "07"), "abc-123", "C:\\proj\\codexy");
    let now = at(1_794_045_600); // 2026-11-07T10:00:00Z + 0
    let events = tmp.path().join("none.jsonl");
    // file mtime is "now" in real time, so give a `now` near real time for the mtime filter
    let real_now = SystemTime::now();
    let s = list_sessions(&events, &home, real_now);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].agent, "codex");
    assert_eq!(s[0].session_id, "abc-123");
    assert_eq!(s[0].cwd, "C:\\proj\\codexy");
    // 2026-11-07T10:00:04Z
    assert_eq!(s[0].last_user_ts, at(1_794_045_604));
    assert_eq!(s[0].label, "codexy add a retry to `fetch_all`");
    let _ = now;
}

#[test]
fn hook_event_trim_keeps_last_2000_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let events = tmp.path().join("e.jsonl");
    let long = "x".repeat(600);
    for i in 0..2500u64 {
        let mut e = ev("user_prompt", &format!("s{i}"), Path::new("p"), i);
        e.cwd = long.clone();
        append_event(&events, &e).unwrap();
    }
    let n = fs::read_to_string(&events).unwrap().lines().count();
    assert!(n <= 2000, "{n}");
    assert!(fs::read_to_string(&events).unwrap().contains("\"s2499\""));
}

#[test]
fn later_session_start_beats_older_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let a = claude_transcript(tmp.path(), "a.jsonl", "a");
    let b = claude_transcript(tmp.path(), "b.jsonl", "b");
    let events = tmp.path().join("events.jsonl");
    append_event(&events, &ev("user_prompt", "A", &a, 300)).unwrap();
    append_event(&events, &ev("user_prompt", "B", &b, 100)).unwrap();
    append_event(&events, &ev("session_start", "B", &b, 500)).unwrap(); // B resumed
    let s = list_sessions(&events, &tmp.path().join("nocodex"), at(600));
    assert_eq!(s[0].session_id, "B");
    assert_eq!(s[0].last_user_ts, at(500));
}

#[test]
fn env_overrides_for_paths() {
    use std::ffi::OsString;
    assert_eq!(codex_home_from(Some("D_cx".into()), Some("C_u".into())), PathBuf::from("D_cx"));
    assert_eq!(codex_home_from(None, Some("C_u".into())), PathBuf::from("C_u").join(".codex"));
    assert_eq!(codex_home_from(Some(OsString::new()), Some("C_u".into())), PathBuf::from("C_u").join(".codex"));
    assert_eq!(events_path_from(Some("X.jsonl".into()), Some("L".into())), Some(PathBuf::from("X.jsonl")));
    assert_eq!(
        events_path_from(None, Some("L".into())),
        Some(PathBuf::from("L").join("vPrompt").join("agent-events.jsonl"))
    );
    assert_eq!(events_path_from(None, None), None);
}

#[test]
fn events_file_lives_under_mac_application_support() {
    use vprompt_core::paths::mac_support_from;
    assert_eq!(
        events_path_from(None, mac_support_from(Some("/Users/u".into())).map(Into::into)),
        Some(PathBuf::from("/Users/u/Library/Application Support/vPrompt/agent-events.jsonl"))
    );
}
