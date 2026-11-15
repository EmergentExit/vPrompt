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
/// Heavy non-project folders (system, package caches) a broad cwd may contain.
/// Case-sensitive, as Windows spells them; `$...` folders are skipped too.
const HEAVY_DIRS: &[&str] = &[
    "AppData", "Program Files", "Program Files (x86)", "ProgramData", "System Volume Information",
    "site-packages", "bower_components", "Pods",
];

/// Walk limits: a cwd like `C:\Users` or a folder of many projects must not
/// be walked without end.
#[derive(Debug, Clone, Copy)]
pub struct WalkCap {
    pub max_files: usize,
    pub max_time: Duration,
}

impl WalkCap {
    pub const DEFAULT: WalkCap = WalkCap { max_files: 5_000, max_time: Duration::from_secs(2) };
}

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
    cap: WalkCap,
    started: std::time::Instant,
    files: usize,
    /// The cap stopped the walk.
    hit: bool,
}

/// A system `Windows` folder (not a project's own `windows` module).
fn is_system_windows(dir: &Path) -> bool {
    dir.join("System32").is_dir()
}

impl Walk<'_> {
    fn add(&mut self, name: &str, mtime: f64, is_file: bool) {
        if useful(name, is_file) && mtime > self.scored.get(name).copied().unwrap_or(-1.0) {
            self.scored.insert(name.to_string(), mtime);
        }
    }

    fn over_cap(&mut self) -> bool {
        if !self.hit && (self.files >= self.cap.max_files || self.started.elapsed() >= self.cap.max_time) {
            self.hit = true;
        }
        self.hit
    }

    fn visit(&mut self, dir: &Path) {
        if self.over_cap() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut newest = 0.0f64;
        let mut subdirs = Vec::new();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                let heavy = HEAVY_DIRS.contains(&name.as_str())
                    || name.starts_with('$')
                    || (name == "Windows" && is_system_windows(&path));
                if !IGNORED_DIRS.contains(&name.as_str()) && !name.starts_with('.') && !heavy {
                    subdirs.push(path);
                }
                continue;
            }
            if self.over_cap() {
                break;
            }
            self.files += 1;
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
/// Walks at most `WalkCap::DEFAULT`.
pub fn extract_project_vocab(root: &Path, limit: usize) -> Vec<String> {
    extract_project_vocab_capped(root, limit, WalkCap::DEFAULT).0
}

/// `extract_project_vocab` with explicit limits; also returns whether a limit
/// stopped the walk (the names found so far are kept).
pub fn extract_project_vocab_capped(root: &Path, limit: usize, cap: WalkCap) -> (Vec<String>, bool) {
    let git_times = if root.join(".git").exists() { git_times(root) } else { HashMap::new() };
    // The time cap is for the walk (git log has its own timeout).
    let started = std::time::Instant::now();
    let mut w = Walk { root, git_times, scored: HashMap::new(), cap, started, files: 0, hit: false };
    w.visit(root);
    let hit = w.hit;
    let mut ranked: Vec<(String, f64)> = w.scored.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    let names = ranked.into_iter().map(|(n, _)| n).filter(|n| seen.insert(n.clone())).take(limit).collect();
    (names, hit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn a_broad_folder_walk_stops_at_the_file_cap() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..60 {
            write(&d.path().join(format!("p{i}")).join(format!("mod_{i}.rs")), &format!("fn symbol_number_{i}() {{}}"));
        }
        let cap = WalkCap { max_files: 20, max_time: Duration::from_secs(60) };
        let (v, hit) = extract_project_vocab_capped(d.path(), 1000, cap);
        assert!(hit, "cap not reported");
        let syms = v.iter().filter(|n| n.starts_with("symbol_number_")).count();
        assert!(syms > 0 && syms <= 20, "{syms} symbols from a 20-file cap");
        // Time cap.
        let (_, hit) = extract_project_vocab_capped(d.path(), 1000, WalkCap { max_files: 1_000_000, max_time: Duration::ZERO });
        assert!(hit);
        // A normal project is under the default cap.
        let (v, hit) = extract_project_vocab_capped(d.path(), 1000, WalkCap::DEFAULT);
        assert!(!hit);
        assert_eq!(v.iter().filter(|n| n.starts_with("symbol_number_")).count(), 60);
    }

    #[test]
    fn heavy_system_and_package_folders_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("src").join("main.rs"), "fn real_function() {}");
        for dir in ["AppData", "site-packages", "Program Files", "$Recycle.Bin", "bower_components"] {
            write(&d.path().join(dir).join("x.rs"), "fn hidden_function_xyz() {}");
        }
        // A system Windows folder (has System32) is skipped; a project's own "windows" module is not.
        write(&d.path().join("Windows").join("System32").join("y.rs"), "fn system_function_xyz() {}");
        write(&d.path().join("platform").join("windows").join("focus.rs"), "fn platform_focus() {}");
        let v = extract_project_vocab(d.path(), 1000);
        assert!(v.contains(&"real_function".to_string()), "{v:?}");
        assert!(v.contains(&"platform_focus".to_string()), "{v:?}");
        assert!(!v.iter().any(|n| n.contains("_xyz")), "{v:?}");
    }

    /// Live: `VPROMPT_WALK_DIR=<folder>` walks a real folder with the default cap.
    #[test]
    #[ignore]
    fn live_walk_with_the_default_cap() {
        let dir = std::env::var("VPROMPT_WALK_DIR").expect("VPROMPT_WALK_DIR");
        let t = std::time::Instant::now();
        let (v, hit) = extract_project_vocab_capped(Path::new(&dir), 150, WalkCap::DEFAULT);
        println!("{dir}: {} names, cap hit {hit}, {:?}", v.len(), t.elapsed());
    }
}
