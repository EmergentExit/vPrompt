//! Agent event log: one JSON line per Claude Code hook event, appended by `vprompt-hook`.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const MAX_BYTES: u64 = 1_000_000;
const KEEP_LINES: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentEvent {
    /// "claude" | "codex"
    pub agent: String,
    /// "session_start" | "user_prompt"
    pub kind: String,
    pub session_id: String,
    pub transcript_path: String,
    pub cwd: String,
    /// Unix seconds.
    pub ts: u64,
}

impl AgentEvent {
    pub fn to_json(&self) -> Value {
        json!({
            "agent": self.agent, "kind": self.kind, "session_id": self.session_id,
            "transcript_path": self.transcript_path, "cwd": self.cwd, "ts": self.ts,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            agent: s("agent")?,
            kind: s("kind")?,
            session_id: s("session_id")?,
            transcript_path: s("transcript_path").unwrap_or_default(),
            cwd: s("cwd").unwrap_or_default(),
            ts: v.get("ts").and_then(Value::as_u64)?,
        })
    }
}

/// Append one event as a single write; trim to the last 2000 lines once the file exceeds 1 MB.
pub fn append_event(path: &Path, e: &AgentEvent) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = e.to_json().to_string();
    line.push('\n');
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())?;
    drop(f);
    if fs::metadata(path)?.len() > MAX_BYTES {
        let text = fs::read_to_string(path)?;
        let lines: Vec<&str> = text.lines().collect();
        let kept = &lines[lines.len().saturating_sub(KEEP_LINES)..];
        let tmp = path.with_extension("jsonl.tmp");
        fs::write(&tmp, format!("{}\n", kept.join("\n")))?;
        fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// All parseable events, oldest first. Missing file / bad lines are skipped.
pub fn read_events(path: &Path) -> Vec<AgentEvent> {
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| AgentEvent::from_json(&v))
        .collect()
}

/// Events file from the `VPROMPT_EVENTS` value (the old `VTEXT_EVENTS` is still
/// accepted for one release), else `<local_app_data>/vPrompt/agent-events.jsonl`.
pub fn events_path_from(env: Option<OsString>, local_app_data: Option<OsString>) -> Option<PathBuf> {
    if let Some(p) = env.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    Some(PathBuf::from(local_app_data?).join("vPrompt").join("agent-events.jsonl"))
}

/// Shared by the hook (writer) and the app (reader).
pub fn default_events_path() -> Option<PathBuf> {
    // Deprecated fallback for one release; the hook stays silent on stdout.
    let env = std::env::var_os("VPROMPT_EVENTS")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("VTEXT_EVENTS").filter(|v| !v.is_empty()));
    events_path_from(env, crate::paths::local_data_base().map(PathBuf::into_os_string))
}
