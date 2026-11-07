//! Uncommitted-change context via the `git` CLI (port of asrbench.context.git_context).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

const DIFF_LIMIT: usize = 6000;
/// At most this many changed files are kept (the most recently modified ones), so an
/// unignored venv or build folder cannot flood the prompt and the hotwords.
pub const MAX_CHANGED_FILES: usize = 200;
const FN_KW: &str = r"(?:async\s+)?(?:def|fn|function|class|pub\s+fn|func)\s+([A-Za-z_]\w*)";

static HUNK_FUNC: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?m)^@@[^@]*@@\s*{FN_KW}")).unwrap());
static ANY_DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?m)^[+-]\s*{FN_KW}")).unwrap());

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitContext {
    pub changed_files: Vec<String>,
    /// Functions / classes the uncommitted diff touches.
    pub functions: Vec<String>,
    pub diff: String,
}

/// Run `git <args>` in `repo`; stdout as UTF-8 (lossy, CRLF folded like Python's text mode).
/// Any failure, non-zero exit or timeout gives an empty string.
pub(crate) fn run_git(repo: &Path, args: &[&str], timeout: Duration) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(repo).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash inside the GUI app
    }
    let Ok(mut child) = cmd.spawn() else { return String::new() };
    let Some(mut stdout) = child.stdout.take() else { return String::new() };
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let buf = reader.join().unwrap_or_default();
    match status {
        Some(s) if s.success() => String::from_utf8_lossy(&buf).replace("\r\n", "\n"),
        _ => String::new(),
    }
}

/// Uncommitted changes: which files, which functions (from hunk headers and changed def lines).
pub fn git_context(repo: &Path) -> GitContext {
    if !repo.is_dir() {
        return GitContext::default();
    }
    let timeout = Duration::from_secs(30);
    let status = run_git(repo, &["status", "--porcelain", "--untracked-files=all"], timeout);
    let mut files: Vec<String> = status
        .lines()
        .filter(|l| l.chars().count() > 3)
        .map(|l| {
            let rest: String = l.chars().skip(3).collect();
            let rest = rest.trim().trim_matches('"');
            rest.rsplit(" -> ").next().unwrap_or(rest).to_string()
        })
        .collect();
    files.sort();
    files.dedup();
    if files.len() > MAX_CHANGED_FILES {
        // Keep the most recently modified (deleted files count as oldest), then name order again.
        let mtime = |f: &String| std::fs::metadata(repo.join(f)).and_then(|m| m.modified()).ok();
        let mut by_age: Vec<(Option<std::time::SystemTime>, String)> = files.into_iter().map(|f| (mtime(&f), f)).collect();
        by_age.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        files = by_age.into_iter().take(MAX_CHANGED_FILES).map(|(_, f)| f).collect();
        files.sort();
    }
    let diff = run_git(repo, &["diff", "-U0", "HEAD"], timeout);
    let mut functions: Vec<String> = Vec::new();
    for re in [&*HUNK_FUNC, &*ANY_DEF] {
        for m in re.captures_iter(&diff) {
            if !functions.contains(&m[1].to_string()) {
                functions.push(m[1].to_string());
            }
        }
    }
    GitContext { changed_files: files, functions, diff: diff.chars().take(DIFF_LIMIT).collect() }
}
