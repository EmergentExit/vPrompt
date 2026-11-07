//! Real context source: current session, git, project vocab (cached), terminal text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use vtext_core::context::claude::read_claude_session;
use vtext_core::context::codex::read_codex_session;
use vtext_core::context::current::{SessionRef, default_codex_home, list_sessions};
use vtext_core::context::events::default_events_path;
use vtext_core::context::git::git_context;
use vtext_core::context::project_vocab::extract_project_vocab;
use vtext_core::pipeline::CapturedContext;

use crate::flow::{Clock, ContextSource};
use crate::platform::{TerminalReader, WindowHandle};

pub const VOCAB_TTL: Duration = Duration::from_secs(5 * 60);
const PROJECT_VOCAB_LIMIT: usize = 150;
/// Session records read per capture.
const SESSION_RECORDS: usize = 200;
const TERMINAL_LINES: usize = 200;

/// Project vocab per cwd, reused for 5 minutes (it walks the tree and runs git log).
#[derive(Default)]
pub struct VocabCache {
    map: Mutex<HashMap<PathBuf, (Instant, Vec<String>)>>,
}

impl VocabCache {
    pub fn get(&self, cwd: &Path, now: Instant, compute: impl FnOnce() -> Vec<String>) -> Vec<String> {
        if let Some((at, v)) = self.map.lock().unwrap_or_else(|e| e.into_inner()).get(cwd) {
            if now.saturating_duration_since(*at) < VOCAB_TTL {
                return v.clone();
            }
        }
        // Computed outside the lock: concurrent captures for other cwds don't wait.
        let v = compute();
        self.map.lock().unwrap_or_else(|e| e.into_inner()).insert(cwd.to_path_buf(), (now, v.clone()));
        v
    }
}

fn norm(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase()
}

/// False for the home directory and drive roots: walking them for project
/// vocab would scan the whole disk.
pub fn is_project_dir(cwd: &Path, home: Option<&Path>) -> bool {
    let c = norm(cwd);
    if c.is_empty() || Path::new(&c).parent().is_none() || c.ends_with(':') {
        return false;
    }
    home.is_none_or(|h| norm(h) != c)
}

pub struct AppContext {
    events: Option<PathBuf>,
    codex_home: PathBuf,
    home: Option<PathBuf>,
    terminal: Arc<dyn TerminalReader + Send + Sync>,
    clock: Arc<dyn Clock>,
    vocab: VocabCache,
}

impl AppContext {
    pub fn new(terminal: Arc<dyn TerminalReader + Send + Sync>, clock: Arc<dyn Clock>) -> Self {
        Self {
            events: default_events_path(),
            codex_home: default_codex_home(),
            home: std::env::var_os("USERPROFILE").map(PathBuf::from),
            terminal,
            clock,
            vocab: VocabCache::default(),
        }
    }
}

impl ContextSource for AppContext {
    fn terminal_text(&self, target: Option<WindowHandle>) -> String {
        match target {
            None => self.terminal.foreground_terminal_text(TERMINAL_LINES),
            Some(h) => self.terminal.terminal_text_of(h, TERMINAL_LINES),
        }
        .unwrap_or_default()
    }

    fn sessions(&self, now: SystemTime) -> Vec<SessionRef> {
        let events = self.events.clone().unwrap_or_default();
        list_sessions(&events, &self.codex_home, now)
    }

    fn read(&self, s: Option<&SessionRef>, terminal: &str) -> Option<CapturedContext> {
        if s.is_none() && terminal.trim().is_empty() {
            return None;
        }
        let cwd = s.map(|s| PathBuf::from(&s.cwd)).filter(|p| !p.as_os_str().is_empty() && p.is_dir());
        let project = cwd.clone().filter(|c| is_project_dir(c, self.home.as_deref()));
        // Session, git and project vocab are independent: read them in parallel.
        let (session, git, vocab) = std::thread::scope(|sc| {
            let session = sc.spawn(|| {
                s.map(|s| {
                    let p = Path::new(&s.transcript_path);
                    if s.agent == "codex" {
                        read_codex_session(p, SESSION_RECORDS)
                    } else {
                        read_claude_session(p, SESSION_RECORDS)
                    }
                })
            });
            let git = sc.spawn(|| cwd.as_deref().map(git_context));
            let vocab = sc.spawn(|| match project.as_deref() {
                Some(c) => self.vocab.get(c, self.clock.now(), || extract_project_vocab(c, PROJECT_VOCAB_LIMIT)),
                None => Vec::new(),
            });
            (
                session.join().unwrap_or_default(),
                git.join().unwrap_or_default(),
                vocab.join().unwrap_or_default(),
            )
        });
        Some(CapturedContext {
            session,
            git,
            terminal: terminal.to_string(),
            project_vocab: vocab,
            label: s.map(|s| s.label.clone()).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn vocab_cached_per_cwd_for_5_min() {
        let cache = VocabCache::default();
        let calls = AtomicUsize::new(0);
        let f = |tag: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            vec![tag.to_string()]
        };
        let t0 = Instant::now();
        let a = Path::new(r"E:\a");
        let b = Path::new(r"E:\b");
        assert_eq!(cache.get(a, t0, || f("a1")), vec!["a1"]);
        assert_eq!(cache.get(a, t0 + Duration::from_secs(299), || f("a2")), vec!["a1"]);
        assert_eq!(cache.get(b, t0 + Duration::from_secs(10), || f("b1")), vec!["b1"]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(cache.get(a, t0 + Duration::from_secs(301), || f("a3")), vec!["a3"]);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn home_and_roots_are_not_projects() {
        let home = Path::new(r"C:\Users\u");
        assert!(!is_project_dir(Path::new(r"C:\Users\u"), Some(home)));
        assert!(!is_project_dir(Path::new(r"C:\Users\u\"), Some(home)));
        assert!(!is_project_dir(Path::new(r"C:\"), Some(home)));
        assert!(is_project_dir(Path::new(r"C:\Users\u\code\vtext"), Some(home)));
        assert!(is_project_dir(Path::new(r"E:\项目\vText"), None));
    }
}
