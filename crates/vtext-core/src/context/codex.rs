//! Codex CLI rollout reader.
//!
//! Format (openai/codex, `codex-rs/rollout/src/recorder.rs` + `protocol/src/protocol.rs`):
//! each line is `{"timestamp":"<ISO8601 Z>","type":"session_meta"|"response_item"|...,"payload":{...}}`.
//! `session_meta.payload` has `id`, `cwd`, `timestamp`; `response_item.payload` with
//! `type:"message"` has `role` and `content:[{type:"input_text"|"output_text", text}]`.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::claude::{SessionContext, Turn};

static BACKTICK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([A-Za-z_][\w.\-/]*)`").unwrap());

#[derive(Debug, Clone, PartialEq)]
pub struct CodexMeta {
    pub id: String,
    pub cwd: String,
}

/// (role, text, timestamp) of a real user / assistant message.
pub(crate) type Msg = (String, String, Option<String>);

fn rows(path: &Path) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(path) else { return Vec::new() };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim_end_matches('\r')).ok())
        .collect()
}

fn meta_of(rows: &[Value]) -> Option<CodexMeta> {
    let p = rows.iter().find(|r| r["type"] == "session_meta")?.get("payload")?;
    Some(CodexMeta {
        id: p.get("id")?.as_str()?.to_string(),
        cwd: p.get("cwd").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

/// Session id and cwd from the `session_meta` row.
pub fn codex_meta(path: &Path) -> Option<CodexMeta> {
    meta_of(&rows(path))
}

/// Codex injects its own context as user messages; those are not things the user said.
fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<environment_context")
        || t.starts_with("# AGENTS.md")
        || t.starts_with("<user_instructions")
        || t.starts_with("<user_shell_command")
        || t.starts_with("<turn_aborted")
}

fn messages(rows: &[Value]) -> Vec<Msg> {
    let mut out = Vec::new();
    for r in rows {
        if r["type"] != "response_item" {
            continue;
        }
        let Some(p) = r.get("payload") else { continue };
        if p["type"] != "message" {
            continue;
        }
        let role = p["role"].as_str().unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = p["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|c| matches!(c["type"].as_str(), Some("input_text" | "output_text")))
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if text.trim().is_empty() || (role == "user" && is_injected(&text)) {
            continue;
        }
        out.push((role.to_string(), text, r["timestamp"].as_str().map(str::to_string)));
    }
    out
}

pub(crate) fn messages_of_file(path: &Path) -> (Option<CodexMeta>, Vec<Msg>) {
    let rows = rows(path);
    (meta_of(&rows), messages(&rows))
}

/// Same shape as the Claude reader; Codex rollouts carry no file-edit / error info we use here.
pub fn read_codex_session(path: &Path, last_n: usize) -> SessionContext {
    let (_, msgs) = messages_of_file(path);
    let msgs = &msgs[msgs.len().saturating_sub(last_n)..];
    let mut ctx = SessionContext::default();
    for (role, text, _) in msgs {
        if role == "assistant" {
            ctx.last_reply = text.clone();
        }
        ctx.recent_turns.push(Turn { role: role.clone(), text: text.clone() });
    }
    for m in BACKTICK_RE.captures_iter(&ctx.last_reply) {
        let n = m[1].to_string();
        if !ctx.names.contains(&n) {
            ctx.names.push(n);
        }
    }
    ctx
}

/// Parse `YYYY-MM-DDTHH:MM:SS[.fff]Z` into Unix seconds.
pub(crate) fn parse_iso_utc(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + hh * 3600 + mm * 60 + ss).ok()
}
