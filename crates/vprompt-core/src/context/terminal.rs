//! Names found in the user's terminal output (port of asrbench.context.terminal_names).

use std::sync::LazyLock;

use regex::Regex;

pub const TERMINAL_TAIL_LINES: usize = 60;
const TERMINAL_NAMES_LIMIT: usize = 40;

static TERM_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\w.-]+\.(?:py|rs|ts|tsx|js|json|toml|csv|md|txt|yaml|yml|log)\b").unwrap());
static TERM_IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z][A-Za-z0-9]*_\w+|\b[A-Z]\w*(?:Error|Exception)\b").unwrap());

/// Last `TERMINAL_TAIL_LINES` lines of the (trimmed) log.
pub fn terminal_tail(log: &str) -> String {
    let lines: Vec<&str> = log.trim().lines().collect();
    lines[lines.len().saturating_sub(TERMINAL_TAIL_LINES)..].join("\n")
}

/// File names, snake_case names and exception names in the end of the terminal output.
pub fn terminal_names(log: &str) -> Vec<String> {
    let tail = terminal_tail(log);
    let mut found: Vec<(usize, &str)> =
        [&*TERM_FILE, &*TERM_IDENT].iter().flat_map(|rx| rx.find_iter(&tail).map(|m| (m.start(), m.as_str()))).collect();
    found.sort();
    let mut out: Vec<String> = Vec::new();
    for (_, n) in found {
        let n = n.trim_matches('.');
        if n.chars().count() >= 3 && !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    out.truncate(TERMINAL_NAMES_LIMIT);
    out
}
