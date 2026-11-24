//! Append-only lifecycle log for diagnosing unexpected exits.
//!
//! Default path: `%LOCALAPPDATA%\vPrompt\logs\app.log` (macOS: `~/Library/Application Support/vPrompt/logs`); when that folder cannot
//! be created, `%TEMP%\vPrompt\app.log`. Every line carries the local timestamp,
//! pid and app version. The file rotates at ~2 MB and keeps three files.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Rotate when the file reaches this size.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// app.log plus app.log.1 and app.log.2.
pub const KEEP: usize = 3;

/// Reason strings: one per exit path, so a log line identifies the path.
pub mod reason {
    pub const TRAY_QUIT: &str = "quit: tray menu";
    pub const CLOSE_DIALOG_QUIT: &str = "quit: close dialog";
    pub const SMOKE_EXIT: &str = "quit: smoke-exit";
    pub const EXIT_REQUESTED: &str = "exit: ExitRequested";
    pub const PROCESS_EXIT: &str = "exit: process";
    pub const PANIC: &str = "exit: panic";
    /// Reserved: Windows GUI builds have no console signal to hook; kept so a
    /// future handler logs a distinct reason.
    #[cfg_attr(not(test), allow(dead_code))]
    pub const SIGNAL: &str = "exit: signal";
    pub const WINDOW_HIDE: &str = "window: hide";
    pub const WINDOW_CLOSE_ASK: &str = "window: close request (ask)";
}

static PATH: OnceLock<PathBuf> = OnceLock::new();
static FALLBACK: OnceLock<PathBuf> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

/// (preferred, fallback) log paths. `local_app_data`/`temp` are injectable for
/// tests; production callers pass the environment variables.
pub fn log_paths(local_app_data: Option<&Path>, temp: Option<&Path>) -> (PathBuf, PathBuf) {
    let app_dir = local_app_data
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
        .join("vPrompt")
        .join("logs")
        .join("app.log");
    let tmp = temp
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
        .join("vPrompt")
        .join("app.log");
    (app_dir, tmp)
}

/// The log file in use (or `%LOCALAPPDATA%\vPrompt\logs\app.log` before init).
pub fn default_log_path() -> PathBuf {
    if let Some(p) = PATH.get() {
        return p.clone();
    }
    let (preferred, fallback) = log_paths(
        vprompt_core::paths::local_data_base().as_deref(),
        temp_base().as_deref(),
    );
    if preferred.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) {
        preferred
    } else {
        fallback
    }
}

/// Temp folder for the log fallback (`%TEMP%` on Windows).
#[cfg(windows)]
fn temp_base() -> Option<PathBuf> {
    std::env::var_os("TEMP").map(PathBuf::from)
}

/// Temp folder for the log fallback.
#[cfg(not(windows))]
fn temp_base() -> Option<PathBuf> {
    Some(std::env::temp_dir())
}

/// Picks the writable path and remembers it for `log`.
pub fn init_default() {
    let (preferred, fallback) = log_paths(
        vprompt_core::paths::local_data_base().as_deref(),
        temp_base().as_deref(),
    );
    let _ = FALLBACK.set(fallback.clone());
    let usable = preferred
        .parent()
        .is_some_and(|d| std::fs::create_dir_all(d).is_ok());
    let _ = PATH.set(if usable { preferred } else { fallback });
}

/// Test seam: uses `path` regardless of the environment.
#[cfg(test)]
pub fn init_at(path: PathBuf) {
    let _ = PATH.set(path);
}

/// One line: local time, pid, version, level, message.
pub fn format_line(level: &str, msg: &str) -> String {
    format!(
        "{} pid={} v{} {level} {msg}",
        timestamp(),
        std::process::id(),
        env!("CARGO_PKG_VERSION")
    )
}

pub fn log(level: &str, msg: &str) {
    let Some(path) = PATH.get() else { return };
    let line = format_line(level, msg);
    // Debug builds keep a console copy (the release exe has no console).
    #[cfg(debug_assertions)]
    eprintln!("{line}");
    if append(path, &line).is_err() {
        if let Some(fallback) = FALLBACK.get() {
            let _ = append(fallback, &line);
        }
    }
}

pub fn info(msg: &str) {
    log("INFO", msg);
}

pub fn debug(msg: &str) {
    log("DEBUG", msg);
}

pub fn warn(msg: &str) {
    log("WARN", msg);
}

/// Appends `line` (newline added) to `path`, rotating first when it is full.
pub fn append(path: &Path, line: &str) -> std::io::Result<()> {
    append_capped(path, line, MAX_BYTES, KEEP)
}

/// Same as `append` with explicit limits (tests use small values).
pub fn append_capped(path: &Path, line: &str, max: u64, keep: usize) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    rotate_if_needed(path, max, keep)?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())?;
    if !line.ends_with('\n') {
        f.write_all(b"\n")?;
    }
    // Explicit flush+sync: a quit path right after a log line must not lose it.
    f.flush()?;
    f.sync_data()?;
    Ok(())
}

/// Forces the current log file to disk (called from exit paths).
pub fn flush() {
    if let Some(path) = PATH.get() {
        flush_path(path);
    }
}

/// Forces `path` to disk; missing files are ignored.
pub fn flush_path(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = f.sync_all();
    }
}

/// Renames `path` to `.1` (shifting older files) once it reaches `max` bytes.
pub fn rotate_if_needed(path: &Path, max: u64, keep: usize) -> std::io::Result<bool> {
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if size < max || keep < 2 {
        return Ok(false);
    }
    // app.log.2 is renamed to app.log.3 only when keep > 3; with keep = 3 the
    // oldest file (app.log.2) is simply overwritten.
    for i in (1..keep - 1).rev() {
        let from = with_suffix(path, i);
        if from.exists() {
            let to = with_suffix(path, i + 1);
            let _ = std::fs::remove_file(&to);
            std::fs::rename(&from, &to)?;
        }
    }
    let first = with_suffix(path, 1);
    let _ = std::fs::remove_file(&first);
    std::fs::rename(path, &first)?;
    Ok(true)
}

fn with_suffix(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

#[cfg(windows)]
fn timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime returns a SYSTEMTIME by value.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

/// Installs a panic hook that writes the panic to the lifecycle log and then
/// chains to the previous hook. Formatting and logging are guarded so a panic
/// in the hook cannot recurse.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| format_panic(info)))
            .unwrap_or_else(|_| "panic (formatting failed)".into());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| log("PANIC", &msg)));
        previous(info);
    }));
}

/// Message + thread + location + a short backtrace.
pub fn format_panic(info: &std::panic::PanicHookInfo<'_>) -> String {
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown".into());
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic>".into()
    };
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let short: Vec<&str> = bt.lines().take(20).collect();
    format!(
        "{} thread '{thread}' at {location}: {payload}\nbacktrace:\n{}",
        reason::PANIC,
        short.join("\n")
    )
}

/// One-line start record: argv plus the effective settings.
pub fn start_line(argv: &[String], mode: &str, hotkey: &str, hidden: bool, autostart: bool) -> String {
    format!(
        "start argv={argv:?} mode={mode} hotkey={hotkey} hidden={hidden} autostart={autostart}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_carry_timestamp_pid_and_version() {
        let line = format_line("INFO", "hello");
        assert!(line.contains("pid="), "{line}");
        assert!(line.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))), "{line}");
        assert!(line.ends_with("INFO hello"), "{line}");
        assert!(line.starts_with("20") || line.starts_with("unix:"), "{line}");
    }

    #[test]
    fn log_paths_prefer_local_app_data_then_temp() {
        let (a, b) = log_paths(Some(Path::new(r"C:\Users\u\AppData\Local")), Some(Path::new(r"C:\Temp")));
        assert!(a.ends_with(Path::new("vPrompt").join("logs").join("app.log")), "{}", a.display());
        assert!(b.ends_with(Path::new("vPrompt").join("app.log")), "{}", b.display());
        let (a, b) = log_paths(None, None);
        assert!(a.is_absolute() && b.is_absolute());
    }

    #[test]
    fn a_line_written_just_before_exit_is_on_disk() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("app.log");
        append_capped(&p, "last-line-before-exit", 1024, 3).unwrap();
        flush_path(&p);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text, "last-line-before-exit\n");
    }

    #[test]
    fn writes_and_rotates_keeping_three_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("logs").join("app.log");
        append_capped(&p, &"a".repeat(20), 10, 3).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains('a'));
        append_capped(&p, "second", 10, 3).unwrap();
        let first = with_suffix(&p, 1);
        assert!(first.is_file(), "rotation must create .1");
        assert!(std::fs::read_to_string(&first).unwrap().contains('a'));
        assert!(std::fs::read_to_string(&p).unwrap().contains("second"));

        // Two more rotations: .1 -> .2, app.log -> .1; .3 must not exist.
        append_capped(&p, &"b".repeat(20), 10, 3).unwrap();
        append_capped(&p, "third", 10, 3).unwrap();
        append_capped(&p, &"c".repeat(20), 10, 3).unwrap();
        append_capped(&p, "fourth", 10, 3).unwrap();
        assert!(with_suffix(&p, 2).is_file(), ".2 keeps the older rotated file");
        assert!(!with_suffix(&p, 3).exists(), "keep 3 means app.log + .1 + .2");
    }

    #[test]
    fn exit_reasons_are_distinct() {
        let all = [
            reason::TRAY_QUIT,
            reason::CLOSE_DIALOG_QUIT,
            reason::EXIT_REQUESTED,
            reason::PROCESS_EXIT,
            reason::PANIC,
            reason::SIGNAL,
            reason::WINDOW_HIDE,
            reason::WINDOW_CLOSE_ASK,
        ];
        let mut set = std::collections::HashSet::new();
        for r in all {
            assert!(set.insert(r), "duplicate exit reason: {r}");
        }
        assert_eq!(set.len(), all.len());
    }

    #[test]
    fn panic_hook_writes_one_line_and_does_not_recurse() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("app.log");
        init_at(p.clone());
        install_panic_hook();
        let r = std::panic::catch_unwind(|| panic!("boom-marker-42"));
        assert!(r.is_err());
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.matches("boom-marker-42").count(), 1, "{text}");
        assert!(text.contains("PANIC"), "{text}");
        assert!(text.contains("backtrace:"), "{text}");
        // Remove our hook so the harness keeps its own.
        let _ = std::panic::take_hook();
    }
}
