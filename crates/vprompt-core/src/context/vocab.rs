//! Hotwords and prompt context assembled from the context readers.

use super::claude::SessionContext;
use super::git::GitContext;
use super::terminal::{terminal_names, terminal_tail};
use crate::PromptContext;

const RECENT_TURNS: usize = 3;
/// Chars of each recent agent turn in the struct prompt for the cloud / >= 8 GB GPU tier.
pub const TURN_CHARS: usize = 1500;
/// Small local models copy context names into the task body; a shorter agent turn keeps fewer
/// context-only names in front of them (e2e on GpuSmall: suspect 3/12 -> 2/12, clean names 28/30).
pub const LOCAL_TURN_CHARS: usize = 400;
/// Turn budget meaning "no prompt context at all" (agent turns, terminal and git are left
/// out of the prompt; the captured context still feeds the hotwords). For tiers whose
/// prompt reading is too slow: ~115 tokens/s on a CPU-only Mac, where 3-4k context tokens
/// cost 20-37 s per utterance.
pub const NO_PROMPT_CONTEXT: usize = 0;
const ERROR_CHARS: usize = 3000;
/// Git file names, and git function names, among the hotwords: they come first and must
/// not push the session's names out of the 60-word ASR prompt.
pub const GIT_FILE_WORDS: usize = 20;
pub const GIT_FUNCTION_WORDS: usize = 20;
/// Upper bound of the git part of the struct prompt.
pub const GIT_SUMMARY_CHARS: usize = 2000;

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
        words.extend(g.changed_files.iter().take(GIT_FILE_WORDS).map(|f| file_name(f).to_string()));
    }
    if let Some(s) = s {
        words.extend(s.files_touched.iter().map(|f| file_name(f).to_string()));
    }
    if let Some(g) = g {
        words.extend(g.functions.iter().take(GIT_FUNCTION_WORDS).cloned());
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

/// Hotwords for the transcript matcher: `words` plus the stems of multi-part file names that are not
/// hotwords themselves (`tests/test_struct.py` -> `test_struct`), so a spoken "test struct" or an ASR
/// "test-struct" is joined to the name people say for the file. Only snake_case or camelCase stems count:
/// single words (`config`) and hyphenated slugs (`ab-report.md`) are skipped.
pub fn with_file_stems(words: &[String]) -> Vec<String> {
    let mut out = words.to_vec();
    for w in words {
        let name = file_name(w);
        let Some(dot) = name.rfind('.').filter(|&k| k > 0) else { continue };
        let stem = &name[..dot];
        let multi = stem.contains('_')
            || stem.as_bytes().windows(2).any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase());
        if multi && !stem.contains('.') && !out.iter().any(|o| o == stem) {
            out.push(stem.to_string());
        }
    }
    out
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `label: a, b, c` with as many items as fit in `max` chars, then `, …`.
fn capped_list(label: &str, items: &[String], max: usize) -> String {
    let mut out = format!("{label}: ");
    for (i, it) in items.iter().enumerate() {
        let sep = if i == 0 { "" } else { ", " };
        if out.chars().count() + sep.len() + it.chars().count() + ", …".chars().count() > max {
            out.push_str(if i == 0 { "…" } else { ", …" });
            break;
        }
        out.push_str(sep);
        out.push_str(it);
    }
    out
}

/// Context excerpts for the struct prompt: last 3 turns (1500 chars each) plus the last error
/// (3000 chars max) as `agent_recent`, the terminal tail (60 lines), changed files plus functions.
pub fn prompt_context(s: Option<&SessionContext>, g: Option<&GitContext>, terminal: &str) -> PromptContext {
    prompt_context_with(s, g, terminal, TURN_CHARS)
}

/// The same context for a local model, with the caller's agent-turn budget (`LOCAL_TURN_CHARS`
/// for GpuSmall/Cpu, `TURN_CHARS` for the >= 8 GB GPU tier).
pub fn prompt_context_local(
    s: Option<&SessionContext>,
    g: Option<&GitContext>,
    terminal: &str,
    turn_chars: usize,
) -> PromptContext {
    if turn_chars == NO_PROMPT_CONTEXT {
        return PromptContext::default();
    }
    prompt_context_with(s, g, terminal, turn_chars)
}

fn prompt_context_with(
    s: Option<&SessionContext>,
    g: Option<&GitContext>,
    terminal: &str,
    turn_chars: usize,
) -> PromptContext {
    let mut agent: Vec<String> = Vec::new();
    if let Some(s) = s {
        let turns = &s.recent_turns[s.recent_turns.len().saturating_sub(RECENT_TURNS)..];
        agent.extend(turns.iter().map(|t| format!("{}: {}", t.role, head_chars(&t.text, turn_chars))));
        if let Some(e) = s.errors.last() {
            let skip = e.chars().count().saturating_sub(ERROR_CHARS);
            agent.push(format!("last error: {}", e.chars().skip(skip).collect::<String>()));
        }
    }
    let mut git: Vec<String> = Vec::new();
    if let Some(g) = g {
        // Each line gets half the budget (the newline is covered by the ", …" slack).
        let half = GIT_SUMMARY_CHARS / 2;
        if !g.changed_files.is_empty() {
            git.push(capped_list("changed files", &g.changed_files, half));
        }
        if !g.functions.is_empty() {
            git.push(capped_list("functions", &g.functions, half - 1));
        }
    }
    PromptContext { agent_recent: agent.join("\n"), terminal_tail: terminal_tail(terminal), git_summary: git.join("\n") }
}
