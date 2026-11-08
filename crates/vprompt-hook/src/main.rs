//! Claude Code hook: reads hook JSON on stdin and appends an event to the events file.
//! Never prints to stdout (UserPromptSubmit stdout is injected into the prompt) and always exits 0.

use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use vprompt_core::context::events::{AgentEvent, append_event, default_events_path};

fn run() -> Option<()> {
    let mut buf = Vec::new();
    std::io::stdin().read_to_end(&mut buf).ok()?;
    let v: Value = serde_json::from_slice(&buf).ok()?;
    let kind = match v.get("hook_event_name")?.as_str()? {
        // Only user-side starts count; `compact` fires on its own while the agent works.
        "SessionStart"
            if matches!(v.get("source").and_then(Value::as_str), Some("startup" | "resume" | "clear")) =>
        {
            "session_start"
        }
        "UserPromptSubmit" => "user_prompt",
        _ => return None,
    };
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let session_id = s("session_id");
    if session_id.is_empty() {
        return None;
    }
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let e = AgentEvent {
        agent: "claude".into(),
        kind: kind.into(),
        session_id,
        transcript_path: s("transcript_path"),
        cwd: s("cwd"),
        ts,
    };
    append_event(&default_events_path()?, &e).ok()
}

fn main() {
    // A hook must never disturb Claude Code: swallow panics silently and always exit 0.
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(run);
}
