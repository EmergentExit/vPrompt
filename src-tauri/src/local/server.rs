//! llama-server child process manager (ASR and LLM servers).
use super::hardware::Tier;
use super::models::ModelSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `--cache-ram 0`: no host-RAM prompt cache. Its default (8 GiB) grows with every request
/// (an ASR entry holds ~100 MiB of audio state) until allocations fail ("bad allocation") on a PC
/// whose commit limit is nearly used up. A single slot still reuses its own KV prefix without it.
const COMMON: [&str; 7] = ["--no-webui", "-np", "1", "--host", "127.0.0.1", "--cache-ram", "0"];
/// Context sizes: ASR prompts are short; the cleanup prompt (s4 rules, examples
/// and context) overflowed 4096 in the e2e run.
const ASR_CTX: &str = "4096";
const LLM_CTX: &str = "8192";

fn s(v: &str) -> String {
    v.to_string()
}

fn ngl(tier: Tier) -> &'static str {
    if tier == Tier::Cpu { "0" } else { "99" }
}

/// `-t` for the CPU tier on macOS: about 2/3 of the physical cores. Measured on a
/// 6-core Mac VM (release -> text, plain template, warm): 6 threads (llama.cpp's
/// default) 5.0 s, 4 threads 2.7 s, 3 threads 2.6 s, 2 threads 3.7 s. Other tiers
/// and Windows keep llama.cpp's default.
fn cpu_threads_for(tier: Tier, cores: usize) -> Option<usize> {
    (cfg!(target_os = "macos") && tier == Tier::Cpu).then(|| (cores * 2).div_ceil(3).max(1))
}

/// Physical cores (`hw.physicalcpu`), else the logical count.
fn physical_cores() -> usize {
    #[cfg(target_os = "macos")]
    {
        let mut n: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>();
        let rc = unsafe {
            libc::sysctlbyname(c"hw.physicalcpu".as_ptr(), (&mut n as *mut libc::c_int).cast(), &mut len, std::ptr::null_mut(), 0)
        };
        if rc == 0 && n > 0 {
            return n as usize;
        }
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

fn push_threads(a: &mut Vec<String>, tier: Tier) {
    if let Some(t) = cpu_threads_for(tier, physical_cores()) {
        a.extend([s("-t"), t.to_string()]);
    }
}

pub fn asr_args(set: &ModelSet, tier: Tier, port: u16) -> Vec<String> {
    let mut a = vec![
        s("-m"),
        set.asr_gguf.to_string_lossy().into_owned(),
        s("--mmproj"),
        set.asr_mmproj.to_string_lossy().into_owned(),
        s("-ngl"),
        s(ngl(tier)),
    ];
    a.extend([s("-c"), s(ASR_CTX)]);
    a.extend(COMMON.iter().map(|x| s(x)));
    a.extend([s("--port"), port.to_string(), s("--temp"), s("0")]);
    if tier == Tier::Cpu {
        a.push(s("--no-mmproj-offload"));
    }
    push_threads(&mut a, tier);
    a
}

/// Host-RAM prompt cache of the LLM server (MiB) on the Mac CPU tier: the
/// dictation and reply-assistant prompts take turns on the one slot, and
/// without it each switch re-reads a ~1300-token system prompt (~11 s on a
/// CPU instead of ~0.3 s). Bounded, unlike the 8 GiB default (see `COMMON`).
const MAC_CPU_LLM_CACHE_MIB: &str = "256";

fn llm_cache_mib(tier: Tier) -> Option<&'static str> {
    (cfg!(target_os = "macos") && tier == Tier::Cpu).then_some(MAC_CPU_LLM_CACHE_MIB)
}

pub fn llm_args(set: &ModelSet, tier: Tier, port: u16) -> Vec<String> {
    let mut a = vec![
        s("-m"),
        set.llm_gguf.to_string_lossy().into_owned(),
        s("-ngl"),
        s(ngl(tier)),
    ];
    a.extend([s("-c"), s(LLM_CTX)]);
    a.extend(COMMON.iter().map(|x| s(x)));
    if let Some(mib) = llm_cache_mib(tier) {
        let i = a.iter().position(|x| x == "--cache-ram").expect("--cache-ram in COMMON");
        a[i + 1] = s(mib);
    }
    a.push(s("--jinja"));
    a.extend([s("--port"), port.to_string()]);
    push_threads(&mut a, tier);
    a
}

/// Picks a free loopback port by binding port 0.
pub fn pick_free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

pub struct LlamaServer {
    child: Child,
    port: u16,
    log_path: PathBuf,
    pid: u32,
}

fn health_ok(port: u16) -> bool {
    let Ok(mut c) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))
    else {
        return false;
    };
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = c.set_write_timeout(Some(Duration::from_secs(2)));
    if c
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 32];
    let n = c.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200")
}

fn log_tail(p: &Path) -> String {
    let data = std::fs::read(p).unwrap_or_default();
    let start = data.len().saturating_sub(2000);
    String::from_utf8_lossy(&data[start..]).into_owned()
}

/// The tail as its own log entry (the caller logs reason + path on the line before).
fn log_tail_entry(p: &Path) {
    let tail = log_tail(p);
    if !tail.trim().is_empty() {
        crate::logging::warn(&format!("llama-server log {}:\n{tail}", p.display()));
    }
}

/// Server logs kept per app run: `%LOCALAPPDATA%\vPrompt\logs` (macOS: Application Support).
pub fn server_log_dir() -> PathBuf {
    vprompt_core::paths::local_data_base()
        .unwrap_or_else(std::env::temp_dir)
        .join("vPrompt")
        .join("logs")
}

/// Server logs to keep (the newest; one start writes two).
pub const KEEP_LOGS: usize = 10;

/// `<dir>/llama-<name>-<unix nanos>.log` (names sort by start time).
pub fn new_log_path(dir: &Path, name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!("llama-{name}-{nanos:020}.log"))
}

/// Deletes all but the newest `keep` `llama-*.log` files in `dir` (per server name, by file name).
pub fn prune_logs(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut by_name: std::collections::BTreeMap<String, Vec<PathBuf>> = Default::default();
    for e in rd.flatten() {
        let f = e.file_name().to_string_lossy().into_owned();
        let Some(rest) = f.strip_prefix("llama-").filter(|_| f.ends_with(".log")) else { continue };
        let name = rest.split('-').next().unwrap_or("").to_string();
        by_name.entry(name).or_default().push(e.path());
    }
    for (_, mut files) in by_name {
        files.sort();
        let n = files.len().saturating_sub(keep);
        for p in &files[..n] {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl LlamaServer {
    /// Starts llama-server on `port` and waits up to 120 s for /health == 200. stdout/stderr go to
    /// a log in `server_log_dir()` that is kept after the server stops (the newest `KEEP_LOGS` per name).
    pub fn start(exe: &Path, args: &[String], port: u16, tier: Tier, name: &str) -> Result<Self, String> {
        // CPU tier: hide the GPU from the CUDA build.
        let env: Vec<(String, String)> = if tier == Tier::Cpu {
            vec![(s("CUDA_VISIBLE_DEVICES"), String::new())]
        } else {
            vec![]
        };
        let dir = server_log_dir();
        let _ = std::fs::create_dir_all(&dir);
        let log = new_log_path(&dir, name);
        let started = Self::start_with(exe, args, &env, port, Duration::from_secs(120), &log);
        prune_logs(&dir, KEEP_LOGS);
        started
    }

    pub fn start_with(
        exe: &Path,
        args: &[String],
        env: &[(String, String)],
        port: u16,
        timeout: Duration,
        log_path: &Path,
    ) -> Result<Self, String> {
        let log_path = log_path.to_path_buf();
        let log = std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
        let log2 = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.args(args).stdin(Stdio::null()).stdout(log).stderr(log2);
        if let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
            cmd.current_dir(dir);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", exe.display()))?;
        // Dies with the app even on a crash (Drop only covers clean exits).
        if let Err(e) = crate::platform::tie_child_to_app(&child) {
            crate::logging::warn(&format!("llama-server not tied to the app: {e}"));
        }
        // From here on, Drop kills the child on any early return.
        let pid = child.id();
        // Listed so the next start can reap it if the app and the watchdog both die.
        #[cfg(target_os = "macos")]
        record_pid(pid);
        crate::logging::info(&format!(
            "llama-server start exe={} pid={pid} port={port} log={}",
            exe.display(),
            log_path.display()
        ));
        let mut server = LlamaServer { child, port, log_path, pid };
        let start = Instant::now();
        loop {
            if let Some(st) = server.child.try_wait().map_err(|e| e.to_string())? {
                // The log can contain model file names: keep it in the log,
                // give the UI only the status and the log path.
                crate::logging::warn(&format!(
                    "llama-server exited early ({st}); log: {}",
                    server.log_path.display()
                ));
                log_tail_entry(&server.log_path);
                return Err(format!(
                    "llama-server exited early ({st}); log: {}",
                    server.log_path.display()
                ));
            }
            if health_ok(port) {
                return Ok(server);
            }
            if start.elapsed() >= timeout {
                crate::logging::warn(&format!(
                    "llama-server not ready after {timeout:?}; log: {}",
                    server.log_path.display()
                ));
                log_tail_entry(&server.log_path);
                return Err(format!(
                    "llama-server not ready after {timeout:?}; log: {}",
                    server.log_path.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The server's stdout/stderr log (kept after the server stops).
    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// None while the process runs and accepts connections; otherwise what
    /// happened. The log tail can contain model file names, so it is logged
    /// here and never returned (the UI only sees the log path).
    pub fn dead_reason(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(st)) => {
                crate::logging::warn(&format!(
                    "llama-server exited ({st}); log: {}",
                    self.log_path.display()
                ));
                log_tail_entry(&self.log_path);
                Some(format!(
                    "llama-server exited ({st}), log: {}",
                    self.log_path.display()
                ))
            }
            Err(e) => Some(format!("llama-server: {e}")),
            Ok(None) => {
                let addr = ([127, 0, 0, 1], self.port).into();
                match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                    Ok(_) => None,
                    Err(e) => Some(format!("llama-server not answering on port {}: {e}", self.port)),
                }
            }
        }
    }

    /// After the load, the weights the GPU now holds and the load-time buffers
    /// still sit in the server's working set; hand them back (Windows only).
    pub fn trim_memory(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let h = windows::Win32::Foundation::HANDLE(self.child.as_raw_handle());
            if !trim_working_set(h) {
                crate::logging::warn(&format!("llama-server pid={}: working set not trimmed", self.pid));
            }
        }
    }

    /// Simulates a crash (tests only).
    #[cfg(test)]
    pub fn kill_for_test(&mut self) {
        crate::logging::info(&format!("llama-server kill pid={} reason=test", self.pid));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Hands the pages a process has touched back to the system. They stay in the
/// standby cache, so what the process touches again returns without a disk
/// read unless another program needed the memory meanwhile.
#[cfg(windows)]
pub(crate) fn trim_working_set(h: windows::Win32::Foundation::HANDLE) -> bool {
    unsafe { windows::Win32::System::ProcessStatus::EmptyWorkingSet(h) }.is_ok()
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        crate::logging::info(&format!(
            "llama-server stop pid={} reason=app stop/kill",
            self.pid
        ));
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(target_os = "macos")]
        {
            // The watchdog exits by itself once the child is gone; reap it.
            crate::platform::macos::watchdog::untie(self.pid);
            forget_pid(self.pid);
        }
        // The log is kept (pruned to the newest KEEP_LOGS at the next start) for crash diagnosis.
    }
}

/// Pid file of running llama-servers (macOS): one "<pid> <start time µs>" line
/// per server in the data folder. A server left behind by a crash is reaped at
/// the next start, only when both the pid and its start time still match.
#[cfg(target_os = "macos")]
mod pid_file {
    use std::path::{Path, PathBuf};

    /// A listed server: pid and process start time (µs since the epoch).
    pub(crate) type Entry = (u32, u64);

    /// `<data folder>/llama-server.pids`; test builds use a per-process temp folder.
    pub fn path() -> PathBuf {
        #[cfg(test)]
        let dir = std::env::temp_dir().join(format!("vprompt-test-pids-{}", std::process::id()));
        #[cfg(not(test))]
        let dir = vprompt_core::paths::local_data_base().unwrap_or_else(std::env::temp_dir).join("vPrompt");
        dir.join("llama-server.pids")
    }

    /// One "<pid> <start>" line; old pid-only lines and junk are None
    /// (0 and 1 are never valid pids).
    fn parse(line: &str) -> Option<Entry> {
        let mut it = line.split_whitespace();
        let pid = it.next()?.parse::<u32>().ok().filter(|&p| p > 1)?;
        let start = it.next()?.parse::<u64>().ok()?;
        it.next().is_none().then_some((pid, start))
    }

    /// Listed servers, in order, one per pid.
    pub(crate) fn read(p: &Path) -> Vec<Entry> {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        let mut out: Vec<Entry> = Vec::new();
        for e in text.lines().filter_map(parse) {
            if !out.iter().any(|o| o.0 == e.0) {
                out.push(e);
            }
        }
        out
    }

    /// Replaces the file atomically (temp file in the same folder, then rename);
    /// an empty list removes it.
    fn write(p: &Path, entries: &[Entry]) {
        if entries.is_empty() {
            let _ = std::fs::remove_file(p);
            return;
        }
        let Some(dir) = p.parent() else { return };
        let _ = std::fs::create_dir_all(dir);
        let text: String = entries.iter().map(|(pid, start)| format!("{pid} {start}\n")).collect();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("llama-server.pids");
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let r = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            crate::logging::warn(&format!("llama-server pid file {}: {e}", p.display()));
        }
    }

    pub(crate) fn record_at(p: &Path, pid: u32, start: u64) {
        let mut entries = read(p);
        entries.retain(|e| e.0 != pid);
        entries.push((pid, start));
        write(p, &entries);
    }

    pub(crate) fn forget_at(p: &Path, pid: u32) {
        let mut entries = read(p);
        entries.retain(|e| e.0 != pid);
        write(p, &entries);
    }

    /// Kills the listed servers that are still the same process (pid and start
    /// time match) and still llama-server, except `keep` (servers of this run,
    /// which stay listed); everything else leaves the file. Returns how many
    /// were killed.
    pub(crate) fn reap_at(
        p: &Path,
        keep: &[u32],
        start_time: &dyn Fn(u32) -> Option<u64>,
        is_llama: &dyn Fn(u32) -> bool,
        kill: &dyn Fn(u32),
    ) -> usize {
        let entries = read(p);
        let mut killed = 0;
        for &(pid, start) in entries.iter().filter(|e| !keep.contains(&e.0)) {
            // A reused pid has another start time; anything else is left alone.
            if start_time(pid) == Some(start) && is_llama(pid) {
                kill(pid);
                killed += 1;
            }
        }
        let kept: Vec<Entry> = entries.into_iter().filter(|e| keep.contains(&e.0)).collect();
        write(p, &kept);
        killed
    }
}

/// Servers started by this run; the lock also serialises pid file access.
#[cfg(target_os = "macos")]
fn own_pids() -> std::sync::MutexGuard<'static, Vec<u32>> {
    static OWN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
    OWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lists a started server (pid and start time) in the pid file. Without a
/// start time it is not listed: it could never be reaped safely.
#[cfg(target_os = "macos")]
pub fn record_pid(pid: u32) {
    let mut own = own_pids();
    own.push(pid);
    match crate::platform::macos::watchdog::start_time(pid) {
        Some(start) => pid_file::record_at(&pid_file::path(), pid, start),
        None => crate::logging::warn(&format!("llama-server pid={pid}: no start time, not listed")),
    }
}

/// Removes a stopped server from the pid file.
#[cfg(target_os = "macos")]
pub fn forget_pid(pid: u32) {
    let mut own = own_pids();
    own.retain(|&x| x != pid);
    pid_file::forget_at(&pid_file::path(), pid);
}

/// Kills llama-servers a previous run left behind (called once at startup).
/// Servers this run started meanwhile are never touched.
#[cfg(target_os = "macos")]
pub fn reap_stale(start_time: &dyn Fn(u32) -> Option<u64>, is_llama: &dyn Fn(u32) -> bool, kill: &dyn Fn(u32)) {
    let own = own_pids();
    let n = pid_file::reap_at(&pid_file::path(), &own, start_time, is_llama, kill);
    if n > 0 {
        crate::logging::info(&format!("llama-server: stopped {n} server(s) left by a previous run"));
    }
}

/// `reap_stale` with the real checks: only a process with the listed pid and
/// start time whose executable is named llama-server is stopped (SIGTERM,
/// then SIGKILL after 2 s).
#[cfg(target_os = "macos")]
pub fn reap_stale_servers() {
    use crate::platform::macos::watchdog;
    reap_stale(&watchdog::start_time, &watchdog::is_llama, &|pid| watchdog::terminate(pid as i32, watchdog::GRACE));
}

#[cfg(all(test, target_os = "macos"))]
mod pid_file_tests {
    use super::pid_file::*;
    use std::cell::RefCell;

    /// Start time the fakes report for every pid (as if each were still the listed process).
    const T: u64 = 1_700_000_000_000_000;
    fn same(_: u32) -> Option<u64> {
        Some(T)
    }

    fn file_with(pids: &[u32]) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("llama-server.pids");
        for &pid in pids {
            record_at(&p, pid, T);
        }
        (d, p)
    }

    fn pids(p: &std::path::Path) -> Vec<u32> {
        read(p).into_iter().map(|e| e.0).collect()
    }

    #[test]
    fn record_and_forget_keep_one_entry_per_line() {
        let (_d, p) = file_with(&[41, 42, 41]);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("42 {T}\n41 {T}\n"));
        forget_at(&p, 41);
        assert_eq!(pids(&p), vec![42]);
        forget_at(&p, 42);
        assert!(read(&p).is_empty());
        assert!(!p.exists(), "an empty list removes the file");
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temp_file() {
        let (d, p) = file_with(&[41, 42]);
        let names: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("llama-server.pids")]);
        assert_eq!(read(&p), vec![(41, T), (42, T)]);
    }

    #[test]
    fn stale_pid_with_other_exe_is_left_alone() {
        let (_d, p) = file_with(&[4242]);
        let killed = RefCell::new(vec![]);
        let n = reap_at(&p, &[], &same, &|_| false, &|pid| killed.borrow_mut().push(pid));
        assert_eq!(n, 0);
        assert!(killed.borrow().is_empty(), "kill must not be called");
        assert!(read(&p).is_empty(), "pid removed from the file");
    }

    #[test]
    fn stale_pid_with_other_start_time_is_left_alone() {
        // The pid was reused (e.g. by the user's own llama-server): another start time.
        let (_d, p) = file_with(&[4242]);
        let killed = RefCell::new(vec![]);
        let n = reap_at(&p, &[], &|_| Some(T + 1), &|_| true, &|pid| killed.borrow_mut().push(pid));
        assert_eq!(n, 0);
        assert!(killed.borrow().is_empty(), "kill must not be called");
        let n = reap_at(&p, &[], &|_| None, &|_| true, &|_| panic!("gone pid"));
        assert_eq!(n, 0);
        assert!(read(&p).is_empty(), "pid removed from the file");
    }

    #[test]
    fn old_format_line_is_dropped_without_killing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("llama-server.pids");
        std::fs::write(&p, "4242\n").unwrap();
        assert!(read(&p).is_empty());
        let n = reap_at(&p, &[], &same, &|_| true, &|_| panic!("an old pid-only line must not be killed"));
        assert_eq!(n, 0);
        assert!(!p.exists(), "old line removed");
    }

    #[test]
    fn stale_llama_pid_is_killed() {
        let (_d, p) = file_with(&[4242, 4343]);
        let killed = RefCell::new(vec![]);
        let n = reap_at(&p, &[], &same, &|pid| pid == 4242, &|pid| killed.borrow_mut().push(pid));
        assert_eq!(n, 1);
        assert_eq!(*killed.borrow(), vec![4242]);
        assert!(read(&p).is_empty());
    }

    #[test]
    fn servers_of_this_run_are_kept() {
        let (_d, p) = file_with(&[4242, 4343]);
        let killed = RefCell::new(vec![]);
        reap_at(&p, &[4343, 7], &same, &|_| true, &|pid| killed.borrow_mut().push(pid));
        assert_eq!(*killed.borrow(), vec![4242]);
        assert_eq!(read(&p), vec![(4343, T)]);
    }

    #[test]
    fn missing_or_garbled_file_is_harmless() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("none").join("llama-server.pids");
        assert_eq!(reap_at(&p, &[], &same, &|_| true, &|_| panic!("nothing to kill")), 0);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("x\n0 {T}\n1 {T}\n-5 {T}\n\n12 {T}\n13 {T} extra\n14 x\n")).unwrap();
        let killed = RefCell::new(vec![]);
        reap_at(&p, &[], &same, &|_| true, &|pid| killed.borrow_mut().push(pid));
        assert_eq!(*killed.borrow(), vec![12], "0, 1 and junk are never killed");
    }

    #[test]
    fn startup_reap_stops_only_llama_server() {
        use crate::platform::macos::watchdog::start_time;
        use crate::platform::macos::watchdog::tests::{spawn_fake_llama, Procs};
        use std::time::Duration;
        let d = tempfile::tempdir().unwrap();
        let mut p = Procs::default();
        let (fake, _) = spawn_fake_llama(&mut p, d.path());
        let other = p.sleep();
        let fake_start = start_time(fake as u32).unwrap();
        // First listed with another start time (as if the pid had been reused): left alone.
        {
            let _g = super::own_pids();
            record_at(&path(), fake as u32, fake_start + 1);
        }
        super::reap_stale_servers();
        assert!(p.running(fake), "a llama-server with another start time was touched");
        assert!(!pids(&path()).contains(&(fake as u32)), "the stale entry leaves the file");
        {
            // As if a crashed run had listed them (same lock as record_pid).
            let _g = super::own_pids();
            record_at(&path(), fake as u32, fake_start);
            record_at(&path(), other as u32, start_time(other as u32).unwrap());
        }
        super::reap_stale_servers();
        assert!(p.exited_within(fake, Duration::from_secs(3)).is_some(), "stale llama-server still running");
        assert!(p.running(other), "a process that is not llama-server was touched");
        let left = pids(&path());
        assert!(!left.contains(&(fake as u32)) && !left.contains(&(other as u32)), "{left:?}");
    }

    #[test]
    fn test_builds_never_use_the_real_data_folder() {
        let p = path();
        assert!(p.starts_with(std::env::temp_dir()), "{}", p.display());
        assert_eq!(p.file_name().unwrap(), "llama-server.pids");
    }
}

#[cfg(test)]
mod smoke {
    use super::*;
    use crate::local::models::models_for;

    /// Starts the real ASR server with dev paths. Run with `--ignored`.
    #[test]
    #[ignore]
    fn real_asr_server_health() {
        let tier = crate::local::hardware::current_tier();
        let set = models_for(tier, None, None);
        let port = pick_free_port().unwrap();
        let srv = LlamaServer::start(&set.server_exe(), &asr_args(&set, tier, port), port, tier, "asr").unwrap();
        assert!(health_ok(port));
        drop(srv);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::local::hardware::Tier;
    use crate::local::models::ModelSet;
    use std::path::PathBuf;

    fn set() -> ModelSet {
        ModelSet {
            asr_gguf: PathBuf::from("a.gguf"),
            asr_mmproj: PathBuf::from("mm.gguf"),
            llm_gguf: PathBuf::from("l.gguf"),
            server_dir: PathBuf::from("bin"),
        }
    }

    #[test]
    fn mac_cpu_tier_uses_two_thirds_of_the_cores() {
        let mac = cfg!(target_os = "macos");
        assert_eq!(cpu_threads_for(Tier::Cpu, 6), mac.then_some(4));
        assert_eq!(cpu_threads_for(Tier::Cpu, 4), mac.then_some(3));
        assert_eq!(cpu_threads_for(Tier::Cpu, 1), mac.then_some(1));
        assert_eq!(cpu_threads_for(Tier::Gpu, 6), None);
        assert_eq!(cpu_threads_for(Tier::GpuSmall, 6), None);
        // GPU tiers never pass -t; the CPU tier passes it on macOS only.
        for a in [asr_args(&set(), Tier::Gpu, 1), llm_args(&set(), Tier::GpuSmall, 1)] {
            assert!(!a.contains(&"-t".to_string()), "{a:?}");
        }
        for a in [asr_args(&set(), Tier::Cpu, 1), llm_args(&set(), Tier::Cpu, 1)] {
            assert_eq!(a.iter().filter(|x| *x == "-t").count(), usize::from(mac), "{a:?}");
        }
        assert!(physical_cores() >= 1);
    }

    #[test]
    fn args_cpu_have_no_offload() {
        let cpu = asr_args(&set(), Tier::Cpu, 8080);
        assert!(cpu.contains(&"--no-mmproj-offload".to_string()));
        let i = cpu.iter().position(|a| a == "-ngl").unwrap();
        assert_eq!(cpu[i + 1], "0");
        let gpu = asr_args(&set(), Tier::Gpu, 8080);
        assert!(!gpu.contains(&"--no-mmproj-offload".to_string()));
        let i = gpu.iter().position(|a| a == "-ngl").unwrap();
        assert_eq!(gpu[i + 1], "99");
        assert!(gpu.contains(&"--temp".to_string()));
        let llm = llm_args(&set(), Tier::Gpu, 9);
        assert!(llm.contains(&"--jinja".to_string()));
        assert!(!llm.contains(&"--mmproj".to_string()));
        // Context size: the ASR server keeps 4096, the cleanup LLM needs 8192.
        let ctx = |a: &[String]| {
            assert_eq!(a.iter().filter(|x| *x == "-c").count(), 1, "{a:?}");
            a[a.iter().position(|x| x == "-c").unwrap() + 1].clone()
        };
        for tier in [Tier::Gpu, Tier::GpuSmall, Tier::Cpu] {
            assert_eq!(ctx(&asr_args(&set(), tier, 1)), "4096");
            assert_eq!(ctx(&llm_args(&set(), tier, 1)), "8192");
        }
        // Small GPU: both servers fully on the GPU, mmproj too.
        let small = asr_args(&set(), Tier::GpuSmall, 8080);
        assert!(!small.contains(&"--no-mmproj-offload".to_string()));
        assert_eq!(small[small.iter().position(|a| a == "-ngl").unwrap() + 1], "99");
        let llm = llm_args(&set(), Tier::GpuSmall, 9);
        assert_eq!(llm[llm.iter().position(|a| a == "-ngl").unwrap() + 1], "99");
        // No unbounded host-RAM prompt cache (default 8 GiB): it grows per request until
        // allocations fail. Only the Mac CPU LLM server gets a small bounded one.
        let cache = |a: &[String]| {
            let i = a.iter().position(|x| x == "--cache-ram").expect("--cache-ram");
            assert_eq!(a.iter().filter(|x| *x == "--cache-ram").count(), 1);
            a[i + 1].clone()
        };
        for tier in [Tier::Gpu, Tier::GpuSmall, Tier::Cpu] {
            assert_eq!(cache(&asr_args(&set(), tier, 1)), "0");
            let want = if cfg!(target_os = "macos") && tier == Tier::Cpu { MAC_CPU_LLM_CACHE_MIB } else { "0" };
            assert_eq!(cache(&llm_args(&set(), tier, 1)), want, "{tier:?}");
        }
    }

    /// Re-entry point: when the test binary is launched with FAKE_SERVER_PIDFILE it
    /// acts as a fake llama-server that never serves.
    #[test]
    fn fake_server_entry() {
        if let Ok(p) = std::env::var("FAKE_SERVER_PIDFILE") {
            std::fs::write(p, std::process::id().to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }

    /// Re-entry point: with FAKE_HEALTH_PORT set, the test binary is a fake
    /// llama-server that answers 200 on that port for 60 s.
    #[test]
    fn fake_health_entry() {
        let Ok(port) = std::env::var("FAKE_HEALTH_PORT") else { return };
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(60));
            std::process::exit(0);
        });
        let l = TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
        for mut c in l.incoming().flatten() {
            let mut buf = [0u8; 512];
            let _ = c.read(&mut buf);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        }
    }

    /// Arguments and environment that make this test binary a healthy fake llama-server on `port`.
    pub(crate) fn fake_health_args(port: u16) -> (Vec<String>, Vec<(String, String)>) {
        let args: Vec<String> =
            ["--exact", "local::server::tests::fake_health_entry", "--nocapture"].iter().map(|s| s.to_string()).collect();
        (args, vec![("FAKE_HEALTH_PORT".to_string(), port.to_string())])
    }

    /// A healthy fake llama-server (this test binary) on a free port, logging to the temp dir.
    pub(crate) fn start_fake() -> Result<LlamaServer, String> {
        let port = pick_free_port().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().unwrap();
        let (args, env) = fake_health_args(port);
        let dir = std::env::temp_dir().join("vprompt-test-logs");
        let _ = std::fs::create_dir_all(&dir);
        prune_logs(&dir, KEEP_LOGS);
        let log = new_log_path(&dir, "fake");
        LlamaServer::start_with(&exe, &args, &env, port, std::time::Duration::from_secs(30), &log)
    }

    // Windows-only: the tie is a kill-on-close Job Object; other platforms do not tie children yet.
    #[cfg(windows)]
    #[test]
    fn started_server_dies_with_the_app() {
        let srv = start_fake().unwrap();
        assert!(crate::platform::child_tied_to_app(&srv.child));
    }

    // macOS: the tie is a watchdog process; the pid is listed while the server runs.
    #[cfg(target_os = "macos")]
    #[test]
    fn started_server_dies_with_the_app() {
        let srv = start_fake().unwrap();
        let pid = srv.pid;
        assert!(crate::platform::child_tied_to_app(&srv.child));
        assert!(pid_file::read(&pid_file::path()).iter().any(|e| e.0 == pid));
        drop(srv);
        assert!(!pid_file::read(&pid_file::path()).iter().any(|e| e.0 == pid), "pid left in the file");
        // Drop reaped the watchdog: nothing is left to untie.
        assert!(crate::platform::macos::watchdog::untie(pid).is_none(), "watchdog left behind");
    }

    #[test]
    fn server_start_times_out_cleanly() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("pid");
        let exe = std::env::current_exe().unwrap();
        let args: Vec<String> = ["--exact", "local::server::tests::fake_server_entry", "--nocapture"]
            .iter().map(|s| s.to_string()).collect();
        let env = vec![("FAKE_SERVER_PIDFILE".to_string(), pidfile.to_string_lossy().to_string())];
        let t = std::time::Instant::now();
        let r = LlamaServer::start_with(&exe, &args, &env, 8, std::time::Duration::from_secs(1), &d.path().join("l.log"));
        assert!(r.is_err());
        assert!(t.elapsed() < std::time::Duration::from_secs(10));
        let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!process_alive(pid));
    }

    #[test]
    fn early_exit_reports_log_tail() {
        let exe = std::env::current_exe().unwrap();
        // Unknown flag makes the test harness exit non-zero immediately.
        let args = vec!["--bogus-flag-xyz".to_string()];
        let d = tempfile::tempdir().unwrap();
        let r = LlamaServer::start_with(&exe, &args, &[], 8, std::time::Duration::from_secs(20), &d.path().join("l.log"));
        let e = r.err().unwrap().to_string();
        assert!(e.contains("exited"), "{e}");
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    }

    /// `kill -0` succeeds while the process exists (the child is reaped by Drop).
    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }
}

#[cfg(test)]
mod log_tests {
    use super::tests::fake_health_args;
    use super::*;

    #[test]
    fn server_log_is_kept_after_the_server_stops() {
        let d = tempfile::tempdir().unwrap();
        let log = new_log_path(d.path(), "llm");
        assert!(log.starts_with(d.path()));
        assert!(log.file_name().unwrap().to_string_lossy().starts_with("llama-llm-"));
        let port = pick_free_port().unwrap();
        let (args, env) = fake_health_args(port);
        let srv = LlamaServer::start_with(&std::env::current_exe().unwrap(), &args, &env, port, Duration::from_secs(30), &log)
            .unwrap();
        assert_eq!(srv.log_path(), log.as_path());
        drop(srv);
        assert!(log.is_file(), "log removed on stop");
    }

    #[test]
    fn old_server_logs_are_pruned() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..15 {
            std::fs::write(d.path().join(format!("llama-asr-{:020}.log", i)), "x").unwrap();
        }
        std::fs::write(d.path().join("other.txt"), "keep").unwrap();
        prune_logs(d.path(), 10);
        let mut left: Vec<String> =
            std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left.len(), 11, "{left:?}");
        assert!(left.contains(&"other.txt".to_string()));
        assert!(!left.contains(&format!("llama-asr-{:020}.log", 4)), "oldest pruned");
        assert!(left.contains(&format!("llama-asr-{:020}.log", 5)));
    }
}

#[cfg(all(test, windows))]
mod trim_tests {
    use super::trim_working_set;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;

    fn own_working_set() -> usize {
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) }.expect("GetProcessMemoryInfo");
        c.WorkingSetSize
    }

    #[test]
    fn trimming_hands_touched_memory_back_to_the_system() {
        let v = vec![1u8; 200 << 20];
        std::hint::black_box(&v);
        let before = own_working_set();
        assert!(trim_working_set(unsafe { GetCurrentProcess() }));
        let after = own_working_set();
        assert!(after + (150 << 20) < before, "working set {before} -> {after} bytes");
        drop(v);
    }
}
