//! Claude Code session reader (port of asrbench.context.read_claude_session).
//!
//! Reads the session JSONL the way ccusage does: no permissions, tolerant of bad / truncated lines.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

static ERROR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Traceback|Error|Exception|FAILED|error\[|panicked|报错").unwrap());
static BACKTICK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([A-Za-z_][\w.\-/]*)`").unwrap());

/// `code names` the assistant put in backticks in a reply, in order, without duplicates.
pub fn backtick_names(reply: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in BACKTICK_RE.captures_iter(reply) {
        let n = m[1].to_string();
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionContext {
    /// Relative to the session's cwd, edit order.
    pub files_touched: Vec<String>,
    /// Tool outputs that look like failures, oldest first.
    pub errors: Vec<String>,
    /// The assistant's last text message.
    pub last_reply: String,
    /// `code names` the assistant mentioned in that reply.
    pub names: Vec<String>,
    /// user / assistant text turns inside the window, oldest first (not in the Python original).
    pub recent_turns: Vec<Turn>,
}

/// Path components in Windows `normpath` spirit: both separators, no "." / empty parts, ".." resolved.
fn components(p: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in p.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| l != ".." && !l.ends_with(':')) {
                    out.pop();
                } else {
                    out.push("..".into());
                }
            }
            _ => out.push(part.to_string()),
        }
    }
    out
}

fn lower(parts: &[String]) -> Vec<String> {
    parts.iter().map(|s| s.to_lowercase()).collect()
}

/// `os.path.normcase(os.path.normpath(p))` joined with backslashes.
fn norm(p: &str) -> String {
    lower(&components(p)).join("\\")
}

/// `os.path.relpath(fp, cwd)` with Windows (case-insensitive) semantics, original case kept from `fp`.
fn relpath(fp: &str, cwd: &str) -> String {
    let f = components(fp);
    let c = components(cwd);
    let (fl, cl) = (lower(&f), lower(&c));
    let common = fl.iter().zip(&cl).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".into(); c.len() - common];
    parts.extend(f[common..].iter().cloned());
    if parts.is_empty() { ".".into() } else { parts.join("\\") }
}

/// Mirrors `_text_of`: strings as-is, lists joined by newline (dict -> its content/text), else empty.
fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|c| match c {
                Value::Object(m) => text_of(m.get("content").or_else(|| m.get("text")).unwrap_or(&Value::Null)),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Plain text of a message for the conversation view: string content or its text blocks.
fn turn_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

/// Parse a session file. Unreadable file -> empty context; bad or cut-off lines are skipped.
pub fn read_claude_session(path: &Path, last_n: usize) -> SessionContext {
    let Ok(bytes) = std::fs::read(path) else { return SessionContext::default() };
    let text = String::from_utf8_lossy(&bytes);
    let rows: Vec<Value> = text
        .lines() // also strips the \r of CRLF files
        .filter_map(|l| serde_json::from_str::<Value>(l.trim_end_matches('\r')).ok())
        .filter(|r| matches!(r.get("type").and_then(Value::as_str), Some("user" | "assistant")))
        .collect();
    let rows = &rows[rows.len().saturating_sub(last_n)..];

    let mut ctx = SessionContext::default();
    let cwd = rows.iter().find_map(|r| r.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty())).unwrap_or("");
    let is_assistant = |r: &Value| r.get("type").and_then(Value::as_str) == Some("assistant");
    for r in rows {
        let content = r.get("message").and_then(|m| m.get("content"));
        if let Some(content) = content {
            let t = turn_text(content);
            if !t.trim().is_empty() {
                let role = if is_assistant(r) { "assistant" } else { "user" };
                ctx.recent_turns.push(Turn { role: role.into(), text: t });
            }
        }
        let Some(Value::Array(blocks)) = content else { continue };
        for c in blocks {
            match c.get("type").and_then(Value::as_str) {
                Some("tool_use") if matches!(
                    c.get("name").and_then(Value::as_str),
                    Some("Edit" | "Write" | "MultiEdit" | "NotebookEdit")
                ) => {
                    let input = c.get("input");
                    let fp = ["file_path", "notebook_path"]
                        .iter()
                        .find_map(|k| input.and_then(|i| i.get(*k)).and_then(Value::as_str).filter(|s| !s.is_empty()));
                    if let Some(fp) = fp {
                        let rel = if !cwd.is_empty() && norm(fp).starts_with(&norm(cwd)) {
                            relpath(fp, cwd)
                        } else {
                            fp.to_string()
                        };
                        let rel = rel.replace('\\', "/");
                        if !ctx.files_touched.contains(&rel) {
                            ctx.files_touched.push(rel);
                        }
                    }
                }
                Some("tool_result") => {
                    let t = text_of(c.get("content").unwrap_or(&Value::Null));
                    let is_error = c.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    if is_error || ERROR_RE.is_match(&t) {
                        ctx.errors.push(tail_chars(&t, 3000));
                    }
                }
                Some("text") if is_assistant(r) => {
                    ctx.last_reply = c.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                }
                _ => {}
            }
        }
    }
    for m in BACKTICK_RE.captures_iter(&ctx.last_reply) {
        let n = m[1].to_string();
        if !ctx.names.contains(&n) {
            ctx.names.push(n);
        }
    }
    ctx
}
