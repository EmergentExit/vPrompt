//! Real context source: current session, git, project vocab (cached), terminal text.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use vprompt_core::context::claude::{SessionContext, read_claude_session};
use vprompt_core::context::codex::read_codex_session;
use vprompt_core::context::current::{SessionRef, default_codex_home, list_sessions};
use vprompt_core::context::events::default_events_path;
use vprompt_core::context::git::{GitContext, git_context};
use vprompt_core::context::project_vocab::{WalkCap, extract_project_vocab_capped};

use crate::flow::{Clock, ContextSource};
use crate::platform::{TerminalReader, WindowHandle};

pub const VOCAB_TTL: Duration = Duration::from_secs(5 * 60);
const PROJECT_VOCAB_LIMIT: usize = 150;
/// Session records read per capture.
const SESSION_RECORDS: usize = 200;
const TERMINAL_LINES: usize = 200;

#[derive(Default)]
struct VocabInner {
    map: HashMap<PathBuf, (Instant, Vec<String>)>,
    /// cwds whose vocab is being computed right now (one computation per cwd).
    busy: HashSet<PathBuf>,
}

/// Project vocab per cwd (it walks the tree and runs git log), stale-while-revalidate:
/// a fresh entry (< 5 min) is returned as is; a stale one is returned at once and
/// refreshed on a background thread; with no entry the caller computes it (the
/// capture runs it on its own thread, so the utterance never waits for it).
#[derive(Default, Clone)]
pub struct VocabCache {
    inner: Arc<Mutex<VocabInner>>,
}

/// Clears the busy flag even if the computation panics.
struct BusyGuard {
    cache: VocabCache,
    key: PathBuf,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.cache.lock().busy.remove(&self.key);
    }
}

impl VocabCache {
    fn lock(&self) -> MutexGuard<'_, VocabInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(
        &self,
        cwd: &Path,
        now: Instant,
        compute: impl FnOnce() -> Vec<String> + Send + 'static,
    ) -> Vec<String> {
        let stale = {
            let mut g = self.lock();
            let cached = g.map.get(cwd).cloned();
            if let Some((at, v)) = &cached {
                if now.saturating_duration_since(*at) < VOCAB_TTL {
                    return v.clone();
                }
            }
            if !g.busy.insert(cwd.to_path_buf()) {
                // Already being computed: serve what we have (maybe nothing).
                return cached.map(|c| c.1).unwrap_or_default();
            }
            cached.map(|c| c.1)
        };
        let guard = BusyGuard { cache: self.clone(), key: cwd.to_path_buf() };
        let run = move || {
            let v = compute();
            guard.cache.lock().map.insert(guard.key.clone(), (now, v.clone()));
            drop(guard);
            v
        };
        match stale {
            Some(old) => {
                std::thread::spawn(run);
                old
            }
            None => run(),
        }
    }
}

/// Comparable spelling of a folder: long names (8.3 short names resolved when
/// the folder exists), backslashes, no `\\?\\` prefix, no trailing `\\` or `\\.`,
/// lowercase.
fn norm(p: &Path) -> String {
    let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut s = p.to_string_lossy().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    loop {
        let t = s.trim_end_matches('\\');
        let t = t.strip_suffix("\\.").unwrap_or(t);
        if t.len() == s.len() {
            break;
        }
        s = t.to_string();
    }
    s.to_lowercase()
}

/// False for the home directory, the folder holding it (`C:\\Users`) and drive
/// roots: walking them for project vocab would scan the whole disk.
pub fn is_project_dir(cwd: &Path, home: Option<&Path>) -> bool {
    let c = norm(cwd);
    if c.is_empty() || !c.contains('\\') || c.ends_with(':') {
        return false;
    }
    home.is_none_or(|h| {
        let h = norm(h);
        let parent = h.rsplit_once('\\').map(|(p, _)| p.to_string()).unwrap_or_default();
        h != c && parent != c
    })
}

pub struct AppContext {
    events: Option<PathBuf>,
    codex_home: PathBuf,
    home: Option<PathBuf>,
    terminal: Arc<dyn TerminalReader + Send + Sync>,
    clock: Arc<dyn Clock>,
    vocab: VocabCache,
    /// Settings' project folder (takes precedence over the session cwd).
    project_dir: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    compute_vocab: Arc<dyn Fn(&Path) -> Vec<String> + Send + Sync>,
    /// Last folder that produced vocab; used when the session cwd yields none.
    last_project: Mutex<Option<PathBuf>>,
}

impl AppContext {
    pub fn new(
        terminal: Arc<dyn TerminalReader + Send + Sync>,
        clock: Arc<dyn Clock>,
        project_dir: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    ) -> Self {
        Self::build(
            default_events_path(),
            default_codex_home(),
            std::env::var_os("USERPROFILE").map(PathBuf::from),
            terminal,
            clock,
            project_dir,
            Arc::new(|dir| {
                let (v, hit) = extract_project_vocab_capped(dir, PROJECT_VOCAB_LIMIT, WalkCap::DEFAULT);
                if hit {
                    crate::logging::info(&format!(
                        "project vocab: walk limit reached ({} files / {:?}); using the names found so far",
                        WalkCap::DEFAULT.max_files,
                        WalkCap::DEFAULT.max_time
                    ));
                }
                v
            }),
        )
    }

    fn build(
        events: Option<PathBuf>,
        codex_home: PathBuf,
        home: Option<PathBuf>,
        terminal: Arc<dyn TerminalReader + Send + Sync>,
        clock: Arc<dyn Clock>,
        project_dir: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
        compute_vocab: Arc<dyn Fn(&Path) -> Vec<String> + Send + Sync>,
    ) -> Self {
        Self {
            events,
            codex_home,
            home,
            terminal,
            clock,
            vocab: VocabCache::default(),
            project_dir,
            compute_vocab,
            last_project: Mutex::new(None),
        }
    }
}

/// The session's cwd, if it is an existing folder.
fn cwd_of(s: &SessionRef) -> Option<PathBuf> {
    Some(PathBuf::from(&s.cwd)).filter(|p| !p.as_os_str().is_empty() && p.is_dir())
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

    fn session(&self, s: &SessionRef) -> Option<SessionContext> {
        let p = Path::new(&s.transcript_path);
        Some(if s.agent == "codex" { read_codex_session(p, SESSION_RECORDS) } else { read_claude_session(p, SESSION_RECORDS) })
    }

    fn git(&self, s: &SessionRef) -> Option<GitContext> {
        cwd_of(s).map(|c| git_context(&c))
    }

    /// Non-agent templates use the personal vocabulary only, never a coding
    /// project's names (neither the Settings project folder nor the last project).
    /// There is no personal dictionary yet, so this is empty.
    fn personal_vocab(&self) -> Vec<String> {
        Vec::new()
    }

    fn project_vocab(&self, s: &SessionRef) -> Vec<String> {
        let mut order: Vec<PathBuf> = Vec::new();
        // 1. The folder chosen in Settings wins (never the home folder or a
        //    drive root: walking those would scan the whole disk).
        if let Some(c) = (self.project_dir)().filter(|p| p.is_dir() && is_project_dir(p, self.home.as_deref())) {
            order.push(c);
        }
        // 2. The current session's cwd (when it is a real project folder).
        if let Some(c) = cwd_of(s).filter(|c| is_project_dir(c, self.home.as_deref())) {
            if !order.contains(&c) {
                order.push(c);
            }
        }
        // 3. The last project that produced vocab (session cwd is home/empty).
        if let Some(last) = self.last_project.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if last.is_dir() && !order.contains(&last) {
                order.push(last);
            }
        }
        for dir in order {
            let compute = self.compute_vocab.clone();
            let d = dir.clone();
            let v = self.vocab.get(&dir, self.clock.now(), move || compute(&d));
            if !v.is_empty() {
                *self.last_project.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
                return v;
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn counted(calls: &Arc<AtomicUsize>, tag: &'static str, delay: Duration) -> impl FnOnce() -> Vec<String> + Send + 'static {
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(delay);
            vec![tag.to_string()]
        }
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn vocab_cached_per_cwd_for_5_min() {
        let cache = VocabCache::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let (a, b) = (Path::new(r"E:\a"), Path::new(r"E:\b"));
        let z = Duration::ZERO;
        assert_eq!(cache.get(a, t0, counted(&calls, "a1", z)), vec!["a1"]);
        assert_eq!(cache.get(a, t0 + Duration::from_secs(299), counted(&calls, "a2", z)), vec!["a1"]);
        assert_eq!(cache.get(b, t0 + Duration::from_secs(10), counted(&calls, "b1", z)), vec!["b1"]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn stale_vocab_is_served_at_once_and_refreshed_in_background() {
        let cache = VocabCache::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let a = Path::new(r"E:\a");
        cache.get(a, t0, counted(&calls, "old", Duration::ZERO));
        // Stale after 5 min: the old list comes back immediately although the refresh takes 400 ms.
        let t1 = t0 + Duration::from_secs(301);
        let started = Instant::now();
        assert_eq!(cache.get(a, t1, counted(&calls, "new", Duration::from_millis(400))), vec!["old"]);
        assert!(started.elapsed() < Duration::from_millis(200), "{:?}", started.elapsed());
        // Single flight: a second stale read while refreshing starts nothing.
        assert_eq!(cache.get(a, t1, counted(&calls, "again", Duration::ZERO)), vec!["old"]);
        wait_for("refresh", || cache.get(a, t1, || vec![]) == vec!["new"]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn cold_vocab_being_computed_is_not_computed_twice() {
        let cache = VocabCache::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();
        let first = {
            let (cache, calls) = (cache.clone(), calls.clone());
            std::thread::spawn(move || cache.get(Path::new(r"E:\c"), t0, counted(&calls, "c1", Duration::from_millis(300))))
        };
        wait_for("first compute", || calls.load(Ordering::SeqCst) == 1);
        assert!(cache.get(Path::new(r"E:\c"), t0, counted(&calls, "c2", Duration::ZERO)).is_empty());
        assert_eq!(first.join().unwrap(), vec!["c1"]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A panicking computation does not leave the cwd stuck as busy.
        let d = Path::new(r"E:\d");
        let c2 = cache.clone();
        let _ = std::thread::spawn(move || c2.get(Path::new(r"E:\d"), t0, || panic!("walk failed"))).join();
        assert_eq!(cache.get(d, t0, counted(&calls, "d1", Duration::ZERO)), vec!["d1"]);
    }

    struct NoTerminal;
    impl TerminalReader for NoTerminal {
        fn foreground_terminal_text(&self, _max_lines: usize) -> Option<String> {
            None
        }
    }
    struct TestClock;
    impl Clock for TestClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn wall(&self) -> SystemTime {
            SystemTime::now()
        }
    }

    fn sref(cwd: &Path) -> SessionRef {
        SessionRef {
            agent: "claude".into(),
            session_id: "s1".into(),
            transcript_path: String::new(),
            cwd: cwd.to_string_lossy().into(),
            last_user_ts: SystemTime::now(),
            label: "project".into(),
        }
    }

    fn test_ctx(
        home: Option<PathBuf>,
        project: Option<PathBuf>,
        compute: Arc<dyn Fn(&Path) -> Vec<String> + Send + Sync>,
    ) -> AppContext {
        AppContext::build(
            None,
            PathBuf::new(),
            home,
            Arc::new(NoTerminal),
            Arc::new(TestClock),
            Arc::new(move || project.clone()),
            compute,
        )
    }

    #[test]
    fn non_agent_templates_get_no_coding_project_vocab() {
        let d = tempfile::tempdir().unwrap();
        let configured = d.path().join("configured");
        std::fs::create_dir_all(&configured).unwrap();
        let ctx = test_ctx(None, Some(configured.clone()), Arc::new(|_| vec!["project_name".into()]));
        // A coding session made it the last project.
        assert_eq!(ctx.project_vocab(&sref(&configured)), vec!["project_name"]);
        assert!(ctx.personal_vocab().is_empty(), "neither the setting nor the last project is used");
    }

    #[test]
    fn project_dir_setting_wins_over_the_session_cwd() {
        let d = tempfile::tempdir().unwrap();
        let configured = d.path().join("configured");
        let session = d.path().join("session");
        std::fs::create_dir_all(&configured).unwrap();
        std::fs::create_dir_all(&session).unwrap();
        let cfg = configured.clone();
        let ctx = test_ctx(
            None,
            Some(configured.clone()),
            Arc::new(move |dir| {
                if dir == cfg { vec!["from_setting".into()] } else { vec!["from_session".into()] }
            }),
        );
        assert_eq!(ctx.project_vocab(&sref(&session)), vec!["from_setting"]);
    }

    #[test]
    fn last_project_is_kept_when_the_session_cwd_has_no_vocab() {
        let d = tempfile::tempdir().unwrap();
        let project = d.path().join("project");
        let home = d.path().join("home");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let p = project.clone();
        let ctx = test_ctx(
            Some(home.clone()),
            None,
            Arc::new(move |dir| if dir == p { vec!["bound".into()] } else { Vec::new() }),
        );
        // First utterance binds the project, then the session cwd is the home
        // folder (no vocab): the last project keeps being used.
        assert_eq!(ctx.project_vocab(&sref(&project)), vec!["bound"]);
        assert_eq!(ctx.project_vocab(&sref(&home)), vec!["bound"]);
    }

    #[test]
    fn empty_setting_without_a_previous_project_stays_empty() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let ctx = test_ctx(Some(home.clone()), None, Arc::new(|_| Vec::new()));
        assert!(ctx.project_vocab(&sref(&home)).is_empty());
    }

    #[test]
    fn a_home_or_drive_root_project_setting_is_not_walked() {
        // Picking the home folder (or a drive root) as the project folder would
        // walk the whole tree on every refresh; the session cwd is used instead.
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let session = home.join("code").join("app");
        std::fs::create_dir_all(&session).unwrap();
        let walked = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let w = walked.clone();
        let ctx = test_ctx(
            Some(home.clone()),
            Some(home.clone()),
            Arc::new(move |dir| {
                w.lock().unwrap().push(dir.to_path_buf());
                vec![format!("from {}", dir.file_name().unwrap().to_string_lossy())]
            }),
        );
        assert_eq!(ctx.project_vocab(&sref(&session)), vec!["from app"]);
        assert!(!walked.lock().unwrap().contains(&home), "home folder walked");
    }

    #[test]
    fn home_is_recognised_in_any_spelling() {
        let home = Path::new(r"C:\Users\u");
        for p in [r"C:/Users/u/", r"c:\users\U\.", r"C:\Users\u\\", r"\\?\C:\Users\u"] {
            assert!(!is_project_dir(Path::new(p), Some(home)), "{p}");
        }
        // The folder holding all user profiles is not a project either.
        assert!(!is_project_dir(Path::new(r"C:\Users"), Some(home)));
        assert!(!is_project_dir(Path::new(r"D:/"), Some(home)));
        assert!(is_project_dir(Path::new(r"C:/Users/u/code/app/."), Some(home)));
        // 8.3 short names (TEMP is often C:\Users\ADAPTA~1\...) resolve to the long name.
        let d = tempfile::tempdir().unwrap();
        let long = std::fs::canonicalize(d.path()).unwrap();
        assert!(!is_project_dir(d.path(), Some(&long)));
        assert!(!is_project_dir(&long, Some(d.path())));
    }

    #[test]
    fn home_and_roots_are_not_projects() {
        let home = Path::new(r"C:\Users\u");
        assert!(!is_project_dir(Path::new(r"C:\Users\u"), Some(home)));
        assert!(!is_project_dir(Path::new(r"C:\Users\u\"), Some(home)));
        assert!(!is_project_dir(Path::new(r"C:\"), Some(home)));
        assert!(is_project_dir(Path::new(r"C:\Users\u\code\vprompt"), Some(home)));
        assert!(is_project_dir(Path::new(r"E:\项目\vText"), None));
    }
}
