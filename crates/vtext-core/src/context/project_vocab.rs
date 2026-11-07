//! Project hotwords from the code itself (port of asrbench.correct.project_vocab).
//!
//! Ruling: Python symbols come from a regex instead of `ast`, so nested defs/methods are included
//! (the ast version also walks nested nodes; only the exotic cases differ, e.g. defs inside strings).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;

use super::git::run_git;

const IGNORED_DIRS: &[&str] = &[
    ".git", ".venv", "venv", "node_modules", "__pycache__", ".pytest_cache", "dist", "build", "target", ".idea",
    ".vscode", "results", "cache", "data", ".mypy_cache", ".ruff_cache",
];
const CODE_EXTS: &[&str] = &[".py", ".rs", ".ts", ".tsx", ".js", ".jsx", ".vue", ".go"];
const OTHER_EXTS: &[&str] =
    &[".md", ".toml", ".json", ".yml", ".yaml", ".ps1", ".sh", ".css", ".html", ".sql", ".txt"];
const MIN_LEN: usize = 4;
const MAX_CODE_BYTES: u64 = 1_000_000;

static PY_DEF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*(?:async\s+)?(?:def|class)\s+(\w+)").unwrap());
static PY_CONST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^([A-Z][A-Z0-9_]*)[ \t]*=(?:[^=]|$)").unwrap());
static REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\bfn\s+([A-Za-z_]\w*)",
        r"\b(?:struct|enum|trait|class|interface|type)\s+([A-Za-z_]\w*)",
        r"\bfunction\s+([A-Za-z_]\w*)",
        r"\b(?:const|static)\s+([A-Z][A-Z0-9_]+)\b",
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
});

fn ordered_unique(mut hits: Vec<(usize, String)>) -> Vec<String> {
    hits.sort_by_key(|h| h.0);
    let mut out: Vec<String> = Vec::new();
    for (_, n) in hits {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn python_symbols(src: &str) -> Vec<String> {
    let hits = [&*PY_DEF, &*PY_CONST]
        .iter()
        .flat_map(|rx| rx.captures_iter(src).map(|c| (c.get(1).unwrap().start(), c[1].to_string())))
        .collect();
    ordered_unique(hits).into_iter().filter(|s| !s.starts_with('_')).collect()
}

fn regex_symbols(src: &str) -> Vec<String> {
    let hits = REGEXES
        .iter()
        .flat_map(|rx| rx.captures_iter(src).map(|c| (c.get(1).unwrap().start(), c[1].to_string())))
        .collect();
    ordered_unique(hits)
}

/// relative path -> last commit time, newest commit wins; empty outside a git repo.
fn git_times(root: &Path) -> HashMap<String, f64> {
    // The last 2000 commits are plenty for ranking and keep big histories fast.
    let out = run_git(root, &["log", "-n", "2000", "--format=@%ct", "--name-only"], Duration::from_secs(60));
    let mut times = HashMap::new();
    let mut ts = 0.0;
    for line in out.lines() {
        if let Some(t) = line.strip_prefix('@') {
            ts = t.trim().parse().unwrap_or(0.0);
        } else if !line.trim().is_empty() {
            times.entry(line.trim().replace('\\', "/")).or_insert(ts); // newest first
        }
    }
    times
}

fn useful(name: &str, is_file: bool) -> bool {
    if name.starts_with("__") || (name.starts_with("test_") && !is_file) {
        return false;
    }
    if is_file {
        Path::new(name).file_stem().is_some_and(|s| s.to_string_lossy().chars().count() >= 3)
    } else {
        name.chars().count() >= MIN_LEN
    }
}

fn mtime_secs(meta: &std::fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

struct Walk<'a> {
    root: &'a Path,
    git_times: HashMap<String, f64>,
    scored: HashMap<String, f64>,
}

impl Walk<'_> {
    fn add(&mut self, name: &str, mtime: f64, is_file: bool) {
        if useful(name, is_file) && mtime > self.scored.get(name).copied().unwrap_or(-1.0) {
            self.scored.insert(name.to_string(), mtime);
        }
    }

    fn visit(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut newest = 0.0f64;
        let mut subdirs = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if !IGNORED_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    subdirs.push(path);
                }
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let ext = path.extension().map(|x| format!(".{}", x.to_string_lossy().to_lowercase())).unwrap_or_default();
            let is_code = CODE_EXTS.contains(&ext.as_str());
            if !is_code && !OTHER_EXTS.contains(&ext.as_str()) {
                continue;
            }
            let rel = path.strip_prefix(self.root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let fallback = mtime_secs(&meta);
            let mtime = if self.git_times.is_empty() { fallback } else { self.git_times.get(&rel).copied().unwrap_or(fallback) };
            newest = newest.max(mtime);
            self.add(&name, mtime, true);
            if is_code && meta.len() < MAX_CODE_BYTES {
                let src = String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
                let syms = if ext == ".py" { python_symbols(&src) } else { regex_symbols(&src) };
                for s in syms {
                    self.add(&s, mtime, false);
                }
            }
        }
        if dir != self.root && newest > 0.0 {
            let n = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.add(&n, newest, false);
        }
        for d in subdirs {
            self.visit(&d);
        }
    }
}

/// Names in the project, most recently changed first: directories, file names, code symbols.
pub fn extract_project_vocab(root: &Path, limit: usize) -> Vec<String> {
    let git_times = if root.join(".git").exists() { git_times(root) } else { HashMap::new() };
    let mut w = Walk { root, git_times, scored: HashMap::new() };
    w.visit(root);
    let mut ranked: Vec<(String, f64)> = w.scored.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    ranked.into_iter().map(|(n, _)| n).filter(|n| seen.insert(n.clone())).take(limit).collect()
}
