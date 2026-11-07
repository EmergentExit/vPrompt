//! Hotwords and prompt context assembled from the context readers.

use super::claude::SessionContext;
use super::git::GitContext;
use super::terminal::{terminal_names, terminal_tail};
use crate::PromptContext;

const RECENT_TURNS: usize = 3;
const TURN_CHARS: usize = 1500;
const ERROR_CHARS: usize = 3000;

/// Last path component, accepting both separators (Python `Path(f).name`).
fn file_name(p: &str) -> &str {
    p.split(['/', '\\']).filter(|s| !s.is_empty()).next_back().unwrap_or("")
}

/// Hotwords from the moment's context. Order: git files, session files, git functions, session names,
/// terminal names, project vocab; deduplicated, first occurrence wins.
pub fn context_vocab(
    s: Option<&SessionContext>,
    g: Option<&GitContext>,
    terminal: &str,
    project: &[String],
) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    if let Some(g) = g {
        words.extend(g.changed_files.iter().map(|f| file_name(f).to_string()));
    }
    if let Some(s) = s {
        words.extend(s.files_touched.iter().map(|f| file_name(f).to_string()));
    }
    if let Some(g) = g {
        words.extend(g.functions.iter().cloned());
    }
    if let Some(s) = s {
        words.extend(s.names.iter().cloned());
    }
    words.extend(terminal_names(terminal));
    words.extend(project.iter().cloned());
    let mut out: Vec<String> = Vec::new();
    for w in words {
        if !w.is_empty() && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Context excerpts for the struct prompt: last 3 turns (1500 chars each) plus the last error
/// (3000 chars max) as `agent_recent`, the terminal tail (60 lines), changed files plus functions.
pub fn prompt_context(s: Option<&SessionContext>, g: Option<&GitContext>, terminal: &str) -> PromptContext {
    let mut agent: Vec<String> = Vec::new();
    if let Some(s) = s {
        let turns = &s.recent_turns[s.recent_turns.len().saturating_sub(RECENT_TURNS)..];
        agent.extend(turns.iter().map(|t| format!("{}: {}", t.role, head_chars(&t.text, TURN_CHARS))));
        if let Some(e) = s.errors.last() {
            let skip = e.chars().count().saturating_sub(ERROR_CHARS);
            agent.push(format!("last error: {}", e.chars().skip(skip).collect::<String>()));
        }
    }
    let mut git: Vec<String> = Vec::new();
    if let Some(g) = g {
        if !g.changed_files.is_empty() {
            git.push(format!("changed files: {}", g.changed_files.join(", ")));
        }
        if !g.functions.is_empty() {
            git.push(format!("functions: {}", g.functions.join(", ")));
        }
    }
    PromptContext { agent_recent: agent.join("\n"), terminal_tail: terminal_tail(terminal), git_summary: git.join("\n") }
}
