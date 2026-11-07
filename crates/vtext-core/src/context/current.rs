//! Which agent session is the user talking to right now.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::codex::{messages_of_file, parse_iso_utc};
use super::events::{AgentEvent, read_events};

const WINDOW: Duration = Duration::from_secs(24 * 3600);
const MANUAL_TTL: Duration = Duration::from_secs(10 * 60);
const LABEL_MAX: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRef {
    pub agent: String,
    pub session_id: String,
    pub transcript_path: String,
    pub cwd: String,
    pub last_user_ts: SystemTime,
    pub label: String,
}

fn folder_name(cwd: &str) -> String {
    cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

fn make_label(cwd: &str, first_msg: Option<&str>) -> String {
    let folder = folder_name(cwd);
    let msg: String = first_msg
        .map(|m| m.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
        .chars()
        .take(LABEL_MAX)
        .collect();
    match (folder.is_empty(), msg.is_empty()) {
        (_, true) => folder,
        (true, false) => msg,
        (false, false) => format!("{folder} {msg}"),
    }
}

/// First real user message in a Claude Code transcript.
fn first_claude_user_message(path: &str) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    for l in String::from_utf8_lossy(&bytes).lines() {
        let Ok(r) = serde_json::from_str::<Value>(l) else { continue };
        if r["type"] != "user" || r["isMeta"] == true {
            continue;
        }
        let text = match &r["message"]["content"] {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join(" "),
            _ => continue,
        };
        let t = text.trim();
        if !t.is_empty() && !t.starts_with('<') {
            return Some(t.to_string());
        }
    }
    None
}

fn secs(t: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(t)
}

fn within_window(t: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(t) {
        Ok(d) => d <= WINDOW,
        Err(_) => true, // in the future (clock skew): keep
    }
}

fn claude_sessions(events: &Path, now: SystemTime) -> Vec<SessionRef> {
    // session_id -> (last event ts of either kind, latest event with a transcript path).
    // SessionStart (new / resumed / restarted) counts as user-side activity like a prompt.
    let mut by_id: HashMap<String, (u64, AgentEvent)> = HashMap::new();
    for e in read_events(events).into_iter().filter(|e| e.agent == "claude") {
        let ent = by_id.entry(e.session_id.clone()).or_insert((0, e.clone()));
        if e.ts >= ent.0 {
            ent.0 = e.ts;
            if !e.transcript_path.is_empty() {
                ent.1 = e;
            }
        }
    }
    by_id
        .into_values()
        .filter_map(|(last, e)| {
            let ts = secs(last);
            within_window(ts, now).then(|| SessionRef {
                label: make_label(&e.cwd, first_claude_user_message(&e.transcript_path).as_deref()),
                agent: "claude".into(),
                session_id: e.session_id,
                transcript_path: e.transcript_path,
                cwd: e.cwd,
                last_user_ts: ts,
            })
        })
        .collect()
}

fn collect_rollouts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_rollouts(&p, out);
        } else if p.extension().is_some_and(|x| x == "jsonl")
            && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-"))
        {
            out.push(p);
        }
    }
}

fn codex_sessions(codex_home: &Path, now: SystemTime) -> Vec<SessionRef> {
    let mut files = Vec::new();
    collect_rollouts(&codex_home.join("sessions"), &mut files);
    let mut out = Vec::new();
    for p in files {
        // Cheap gate first: skip stale files by mtime before parsing.
        let Ok(mtime) = fs::metadata(&p).and_then(|m| m.modified()) else { continue };
        if !within_window(mtime, now) {
            continue;
        }
        let (meta, msgs) = messages_of_file(&p);
        let Some(meta) = meta else { continue };
        let last_user = msgs.iter().rev().find(|m| m.0 == "user");
        // Rows without a parseable timestamp fall back to the file mtime.
        let ts = last_user.and_then(|m| m.2.as_deref()).and_then(parse_iso_utc).map_or(mtime, secs);
        out.push(SessionRef {
            label: make_label(&meta.cwd, msgs.iter().find(|m| m.0 == "user").map(|m| m.1.as_str())),
            agent: "codex".into(),
            session_id: meta.id,
            transcript_path: p.to_string_lossy().into_owned(),
            cwd: meta.cwd,
            last_user_ts: ts,
        });
    }
    out
}

/// Codex home from the `CODEX_HOME` value, else `<home>/.codex`.
pub fn codex_home_from(env: Option<OsString>, home: Option<PathBuf>) -> PathBuf {
    match env.filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => home.unwrap_or_default().join(".codex"),
    }
}

/// `CODEX_HOME`, else `~/.codex`.
pub fn default_codex_home() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    codex_home_from(std::env::var_os("CODEX_HOME"), home)
}

/// Sessions active in the last 24 h (Claude via hook events, Codex via rollout files), newest user turn first.
pub fn list_sessions(events: &Path, codex_home: &Path, now: SystemTime) -> Vec<SessionRef> {
    let mut all = claude_sessions(events, now);
    all.extend(codex_sessions(codex_home, now));
    all.sort_by(|a, b| b.last_user_ts.cmp(&a.last_user_ts).then_with(|| a.session_id.cmp(&b.session_id)));
    all
}

/// A manual pick wins while it is under 10 minutes old; otherwise the most recent user turn.
pub fn pick_current(
    sessions: &[SessionRef],
    manual: Option<(String, SystemTime)>,
    now: SystemTime,
) -> Option<SessionRef> {
    if let Some((id, at)) = manual {
        let fresh = now.duration_since(at).map_or(true, |d| d < MANUAL_TTL);
        if fresh {
            if let Some(s) = sessions.iter().find(|s| s.session_id == id) {
                return Some(s.clone());
            }
        }
    }
    sessions.first().cloned()
}
