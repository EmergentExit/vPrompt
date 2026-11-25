//! Child processes die with the app (macOS replacement for the Windows
//! kill-on-close Job Object).
//!
//! `tie_to_app` starts a tiny watchdog: this app's own executable run as
//! `--watchdog <app_pid> <child_pid>`. `main.rs` hands those arguments to
//! `watchdog_main` before anything else (no logging, no Tauri). The watchdog
//! waits on both pids with kqueue (`EVFILT_PROC` / `NOTE_EXIT`): when the app
//! goes first (also a crash or `kill -9`) it terminates the child; when the
//! child goes first it simply exits.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// First argument that turns the executable into a watchdog.
pub const FLAG: &str = "--watchdog";
/// Time a child gets between SIGTERM and SIGKILL.
pub const GRACE: Duration = Duration::from_secs(2);

/// Watchdog exit codes.
pub const CHILD_EXITED: i32 = 0;
pub const CHILD_TERMINATED: i32 = 1;
pub const SETUP_FAILED: i32 = 2;

/// `Some(exit code)` only for `<exe> --watchdog <app_pid> <child_pid>`; every
/// other command line returns `None` without side effects.
pub fn watchdog_main<I, S>(args: I) -> Option<i32>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut it = args.into_iter().skip(1);
    if it.next()?.as_ref() != OsStr::new(FLAG) {
        return None;
    }
    let pid = |a: Option<S>| a.and_then(|a| a.as_ref().to_str()?.parse::<i32>().ok());
    let (app, child) = (pid(it.next()), pid(it.next()));
    Some(match (app, child, it.next()) {
        (Some(app), Some(child), None) => watch(app, child, GRACE),
        _ => SETUP_FAILED,
    })
}

/// Pids that may be watched and signalled: never 0 / negative (process groups,
/// everything), 1 (launchd) or this process.
fn valid_pid(pid: i32) -> bool {
    pid > 1 && pid as u32 != std::process::id()
}

/// A kqueue that is closed on drop.
struct Kq(i32);

impl Kq {
    fn new() -> Option<Kq> {
        // SAFETY: plain syscall without arguments.
        let fd = unsafe { libc::kqueue() };
        (fd >= 0).then_some(Kq(fd))
    }

    /// Registers NOTE_EXIT for each pid. Ok(per pid: false = already gone).
    fn watch_exit(&self, pids: &[i32]) -> Result<Vec<bool>, i32> {
        let changes: Vec<libc::kevent> = pids
            .iter()
            .map(|&p| libc::kevent {
                ident: p as libc::uintptr_t,
                filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD | libc::EV_RECEIPT,
                fflags: libc::NOTE_EXIT,
                data: 0,
                udata: std::ptr::null_mut(),
            })
            .collect();
        // SAFETY: zeroed kevent is a valid value (integers and a null pointer).
        let mut out: Vec<libc::kevent> = vec![unsafe { std::mem::zeroed() }; pids.len()];
        // SAFETY: both buffers live for the call and their lengths are passed.
        let n = unsafe {
            libc::kevent(
                self.0,
                changes.as_ptr(),
                changes.len() as i32,
                out.as_mut_ptr(),
                out.len() as i32,
                std::ptr::null(),
            )
        };
        if n < 0 {
            return Err(errno());
        }
        let mut alive = vec![true; pids.len()];
        // EV_RECEIPT: one EV_ERROR entry per change, data = errno (0 = registered).
        for r in &out[..n as usize] {
            let Some(i) = pids.iter().position(|&p| p as libc::uintptr_t == r.ident) else { continue };
            match r.data as i32 {
                0 => {}
                libc::ESRCH => alive[i] = false,
                e => return Err(e),
            }
        }
        Ok(alive)
    }

    /// Next exited pid; `None` on timeout. `timeout` None waits forever.
    fn next_exit(&self, timeout: Option<Duration>) -> Result<Option<i32>, i32> {
        let ts = timeout.map(|t| libc::timespec { tv_sec: t.as_secs() as _, tv_nsec: t.subsec_nanos() as _ });
        let tsp = ts.as_ref().map_or(std::ptr::null(), |t| t as *const libc::timespec);
        // SAFETY: zeroed kevent is a valid value.
        let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
        // SAFETY: one output slot, no changes; `tsp` is null or points to `ts`.
        let n = unsafe { libc::kevent(self.0, std::ptr::null(), 0, &mut ev, 1, tsp) };
        match n {
            n if n < 0 => Err(errno()),
            0 => Ok(None),
            _ => Ok(Some(ev.ident as i32)),
        }
    }
}

impl Drop for Kq {
    fn drop(&mut self) {
        // SAFETY: closes the descriptor this value owns.
        unsafe { libc::close(self.0) };
    }
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// `kill(pid, sig)`; false when the process is gone (ESRCH).
fn signal(pid: i32, sig: i32) -> bool {
    // SAFETY: plain syscall; callers only pass `valid_pid` pids.
    unsafe { libc::kill(pid, sig) == 0 || errno() != libc::ESRCH }
}

/// Waits until the app or the child exits. App first: SIGTERM the child,
/// wait up to `grace`, then SIGKILL. Returns one of the exit codes above.
pub(crate) fn watch(app_pid: i32, child_pid: i32, grace: Duration) -> i32 {
    if !valid_pid(app_pid) || !valid_pid(child_pid) || app_pid == child_pid {
        return SETUP_FAILED;
    }
    let Some(kq) = Kq::new() else { return SETUP_FAILED };
    let alive = match kq.watch_exit(&[app_pid, child_pid]) {
        Ok(a) => a,
        Err(_) => return SETUP_FAILED,
    };
    if !alive[1] {
        return CHILD_EXITED;
    }
    if alive[0] {
        loop {
            match kq.next_exit(None) {
                Ok(Some(p)) if p == child_pid => return CHILD_EXITED,
                Ok(Some(p)) if p == app_pid => break,
                Ok(_) => {}
                Err(libc::EINTR) => {}
                Err(_) => return SETUP_FAILED,
            }
        }
    }
    terminate(child_pid, grace);
    CHILD_TERMINATED
}

/// SIGTERM, wait up to `grace` for the process to exit, then SIGKILL. A
/// process that is already gone is left alone.
pub(crate) fn terminate(pid: i32, grace: Duration) {
    if !valid_pid(pid) {
        return;
    }
    // NOTE_EXIT also fires for a child that becomes a zombie (kill(pid, 0) still
    // succeeds on a zombie), so the wait does not run the full grace period then.
    let kq = Kq::new();
    let registered = match kq.as_ref().map(|k| k.watch_exit(&[pid])) {
        Some(Ok(a)) if !a[0] => return,
        Some(Ok(_)) => true,
        _ => false,
    };
    if !signal(pid, libc::SIGTERM) {
        return;
    }
    let deadline = std::time::Instant::now() + grace;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let slice = left.min(Duration::from_millis(50));
        match kq.as_ref().filter(|_| registered) {
            Some(k) => {
                if let Ok(Some(p)) = k.next_exit(Some(slice))
                    && p == pid
                {
                    return;
                }
            }
            None => std::thread::sleep(slice),
        }
        if !signal(pid, 0) {
            return;
        }
    }
    signal(pid, libc::SIGKILL);
}

/// Start time of `pid` in microseconds since the epoch (`pbi_start_tvsec` /
/// `pbi_start_tvusec`), or None when there is no such process. Together with the
/// pid it identifies one process: a reused pid has another start time.
pub fn start_time(pid: u32) -> Option<u64> {
    let pid = i32::try_from(pid).ok().filter(|&p| p > 1)?;
    // SAFETY: proc_bsdinfo is plain data; zeroed is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the buffer is writable for the size passed.
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    (n == size).then(|| info.pbi_start_tvsec.saturating_mul(1_000_000).saturating_add(info.pbi_start_tvusec))
}

/// True when the executable of `pid` is named `llama-server`.
pub fn is_llama(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false };
    if !valid_pid(pid) {
        return false;
    }
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is writable for the size passed.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return false;
    }
    use std::os::unix::ffi::OsStrExt;
    let path = std::path::Path::new(OsStr::from_bytes(&buf[..n as usize]));
    path.file_name() == Some(OsStr::new("llama-server"))
}

fn ties() -> &'static Mutex<HashMap<u32, Child>> {
    static TIES: OnceLock<Mutex<HashMap<u32, Child>>> = OnceLock::new();
    TIES.get_or_init(Default::default)
}

/// The watchdog command line (test builds re-enter the test binary instead,
/// see `tests::watchdog_entry`).
fn watchdog_command(app_pid: u32, child_pid: u32) -> std::io::Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    cmd.args([FLAG.to_string(), app_pid.to_string(), child_pid.to_string()]);
    #[cfg(test)]
    cmd.args(["--exact", "platform::macos::watchdog::tests::watchdog_entry", "--nocapture"])
        .env(TEST_WATCHDOG_ENV, format!("{app_pid} {child_pid}"));
    Ok(cmd)
}

/// Starts a watchdog for `child` (see the module docs).
pub fn tie_to_app(child: &Child) -> super::super::Result<()> {
    let pid = child.id();
    let wd = watchdog_command(std::process::id(), pid)
        .and_then(|mut c| c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn())
        .map_err(|e| super::super::err("watchdog", e))?;
    let mut m = ties().lock().unwrap_or_else(|e| e.into_inner());
    // Reap watchdogs whose child is gone (no zombies, no growing map).
    m.retain(|_, w| matches!(w.try_wait(), Ok(None)));
    if let Some(mut old) = m.insert(pid, wd) {
        // A reused pid: the old watchdog's child is gone already.
        let _ = old.kill();
        let _ = old.wait();
    }
    Ok(())
}

/// True while a watchdog for `child` runs.
pub fn is_tied(child: &Child) -> bool {
    let mut m = ties().lock().unwrap_or_else(|e| e.into_inner());
    m.get_mut(&child.id()).is_some_and(|w| matches!(w.try_wait(), Ok(None)))
}

/// Forgets the watchdog of a child that was stopped and reaped. Returns the
/// watchdog's exit status (it normally exits by itself right away).
pub fn untie(child_pid: u32) -> Option<ExitStatus> {
    let mut w = ties().lock().unwrap_or_else(|e| e.into_inner()).remove(&child_pid)?;
    let t = std::time::Instant::now();
    while t.elapsed() < Duration::from_millis(500) {
        match w.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    // Still running (the child is gone, so nothing is left to protect).
    let _ = w.kill();
    w.wait().ok()
}

/// Test builds spawn the test binary itself as the watchdog (see `watchdog_entry`).
#[cfg(test)]
const TEST_WATCHDOG_ENV: &str = "VPROMPT_TEST_WATCHDOG";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    /// Kills and reaps every process it holds, also when an assert fails.
    #[derive(Default)]
    pub(crate) struct Procs(Vec<Child>);

    impl Procs {
        pub(crate) fn sleep(&mut self) -> i32 {
            self.spawn(Command::new("/bin/sleep").arg("30"))
        }
        fn spawn(&mut self, cmd: &mut Command) -> i32 {
            let c = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            let pid = c.id() as i32;
            self.0.push(c);
            pid
        }
        fn get(&mut self, pid: i32) -> &mut Child {
            self.0.iter_mut().find(|c| c.id() as i32 == pid).unwrap()
        }
        /// SIGKILL and reap (the pid is gone afterwards).
        fn kill(&mut self, pid: i32) {
            let c = self.get(pid);
            let _ = c.kill();
            let _ = c.wait();
        }
        /// Polls (and reaps) until `pid` exited, at most `max`.
        pub(crate) fn exited_within(&mut self, pid: i32, max: Duration) -> Option<Duration> {
            let t = Instant::now();
            let c = self.get(pid);
            while t.elapsed() < max {
                if c.try_wait().unwrap().is_some() {
                    return Some(t.elapsed());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            None
        }
        pub(crate) fn running(&mut self, pid: i32) -> bool {
            self.get(pid).try_wait().unwrap().is_none()
        }
    }

    impl Drop for Procs {
        fn drop(&mut self) {
            for c in &mut self.0 {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// A copy of this test binary named `llama-server`, running the fake server
    /// (a copied /bin/sleep is killed by code signing here). Returns its pid
    /// once it runs, and the copy's path.
    pub(crate) fn spawn_fake_llama(p: &mut Procs, dir: &std::path::Path) -> (i32, std::path::PathBuf) {
        let exe = dir.join("llama-server");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let pidfile = dir.join("fake.pid");
        let pid = p.spawn(
            Command::new(&exe)
                .args(["--exact", "local::server::tests::fake_server_entry", "--nocapture"])
                .env("FAKE_SERVER_PIDFILE", &pidfile),
        );
        let t = Instant::now();
        while !pidfile.exists() {
            assert!(p.running(pid), "fake llama-server exited");
            assert!(t.elapsed() < Duration::from_secs(10), "fake llama-server did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        (pid, exe)
    }

    fn watch_in_thread(app: i32, child: i32, grace: Duration) -> mpsc::Receiver<i32> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(watch(app, child, grace));
        });
        rx
    }

    #[test]
    fn child_dies_when_app_is_killed() {
        let mut p = Procs::default();
        let (app, child) = (p.sleep(), p.sleep());
        let rx = watch_in_thread(app, child, GRACE);
        std::thread::sleep(Duration::from_millis(200));
        assert!(p.running(child));
        p.kill(app);
        let t = p.exited_within(child, Duration::from_secs(3));
        assert!(t.is_some(), "child still running 3 s after the app was killed");
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), CHILD_TERMINATED);
    }

    #[test]
    fn watchdog_exits_when_child_exits() {
        let mut p = Procs::default();
        let (app, child) = (p.sleep(), p.sleep());
        let rx = watch_in_thread(app, child, GRACE);
        std::thread::sleep(Duration::from_millis(200));
        p.kill(child);
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), CHILD_EXITED);
        assert!(p.running(app), "the app must never be touched");
    }

    #[test]
    fn app_already_gone_kills_child_at_once() {
        let mut p = Procs::default();
        let (app, child) = (p.sleep(), p.sleep());
        p.kill(app);
        let rx = watch_in_thread(app, child, GRACE);
        assert!(p.exited_within(child, Duration::from_secs(3)).is_some());
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), CHILD_TERMINATED);
    }

    #[test]
    fn child_already_gone_returns_at_once() {
        let mut p = Procs::default();
        let (app, child) = (p.sleep(), p.sleep());
        p.kill(child);
        let rx = watch_in_thread(app, child, GRACE);
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), CHILD_EXITED);
        assert!(p.running(app));
    }

    #[test]
    fn child_ignoring_sigterm_gets_sigkill_after_grace() {
        let mut p = Procs::default();
        let stubborn = p.spawn(Command::new("/bin/sh").args(["-c", "trap '' TERM; exec /bin/sleep 30"]));
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        terminate(stubborn, Duration::from_millis(300));
        assert!(t.elapsed() >= Duration::from_millis(300), "SIGKILL came before the grace period ended");
        assert!(p.exited_within(stubborn, Duration::from_secs(2)).is_some());
    }

    #[test]
    fn dangerous_pids_are_refused() {
        // kill(0) / kill(-1) / kill(1) would hit the process group, everything, launchd.
        for (app, child) in [(0, 0), (-1, -1), (1, 1), (std::process::id() as i32, 0), (std::process::id() as i32, -1)] {
            assert_eq!(watch(app, child, Duration::from_millis(10)), SETUP_FAILED);
        }
    }

    #[test]
    fn watchdog_main_only_takes_its_own_command_line() {
        assert_eq!(watchdog_main(["vprompt"]), None);
        assert_eq!(watchdog_main(["vprompt", "--autostart"]), None);
        assert_eq!(watchdog_main(["vprompt", "--smoke-exit", "--watchdog", "1", "2"]), None);
        assert_eq!(watchdog_main(Vec::<String>::new()), None);
        assert_eq!(watchdog_main(["vprompt", FLAG]), Some(SETUP_FAILED));
        assert_eq!(watchdog_main(["vprompt", FLAG, "12", "x"]), Some(SETUP_FAILED));
        assert_eq!(watchdog_main(["vprompt", FLAG, "12", "13", "14"]), Some(SETUP_FAILED));
        assert_eq!(watchdog_main(["vprompt", FLAG, "-1", "0"]), Some(SETUP_FAILED));
    }

    #[test]
    fn is_llama_checks_the_executable_name() {
        assert!(!is_llama(std::process::id()));
        let d = tempfile::tempdir().unwrap();
        let mut p = Procs::default();
        let (fake, _) = spawn_fake_llama(&mut p, d.path());
        let other = p.sleep();
        assert!(is_llama(fake as u32));
        assert!(!is_llama(other as u32));
        p.kill(fake);
        assert!(!is_llama(fake as u32), "a gone pid is never llama-server");
    }

    #[test]
    fn start_time_identifies_a_live_process() {
        let me = start_time(std::process::id()).expect("own start time");
        assert_eq!(start_time(std::process::id()), Some(me), "stable");
        let mut p = Procs::default();
        let other = p.sleep();
        let t = start_time(other as u32).expect("child start time");
        assert!(t >= me, "a child starts after its parent");
        p.kill(other);
        assert_eq!(start_time(other as u32), None, "a gone pid has no start time");
        for bad in [0, 1, u32::MAX] {
            assert_eq!(start_time(bad), None, "{bad}");
        }
    }

    /// Re-entry point: with VPROMPT_TEST_WATCHDOG="<app> <child>" this test
    /// binary is the watchdog (`tie_to_app` spawns it that way under test).
    #[test]
    fn watchdog_entry() {
        let Ok(v) = std::env::var(TEST_WATCHDOG_ENV) else { return };
        let mut args = vec!["vprompt".to_string(), FLAG.to_string()];
        args.extend(v.split_whitespace().map(str::to_string));
        std::process::exit(watchdog_main(args).unwrap_or(SETUP_FAILED));
    }

    #[test]
    fn tied_child_has_a_watchdog_that_leaves_with_it() {
        let mut p = Procs::default();
        let child = p.sleep();
        tie_to_app(p.get(child)).unwrap();
        // The watchdog is up and stays up while the child runs.
        std::thread::sleep(Duration::from_millis(500));
        assert!(is_tied(p.get(child)));
        p.kill(child);
        let st = untie(child as u32).expect("watchdog status");
        assert_eq!(st.code(), Some(CHILD_EXITED), "watchdog must exit by itself: {st:?}");
        assert!(!is_tied(p.get(child)));
        assert!(untie(child as u32).is_none());
    }

    /// Live check with the real binary: `cargo build` first, then
    /// `cargo test -p vprompt --lib watchdog::tests::live_ -- --ignored --nocapture`
    /// (`VPROMPT_WATCHDOG_EXE` overrides `target/debug/vprompt`).
    #[test]
    #[ignore]
    fn live_watchdog_binary_kills_child_when_app_is_killed() {
        let exe = std::env::var_os("VPROMPT_WATCHDOG_EXE").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/vprompt")
        });
        assert!(exe.is_file(), "build the app first: {}", exe.display());
        let mut p = Procs::default();
        let (app, child) = (p.sleep(), p.sleep());
        let wd = p.spawn(Command::new(&exe).args([FLAG, &app.to_string(), &child.to_string()]));
        std::thread::sleep(Duration::from_millis(500));
        assert!(p.running(wd) && p.running(child));
        let t = Instant::now();
        p.kill(app);
        let gone = p.exited_within(child, Duration::from_secs(3));
        println!("live: app={app} child={child} watchdog={wd} child gone after {gone:?} (kill -9 at {:?})", t.elapsed());
        assert!(gone.is_some(), "child still running 3 s after kill -9 of the app");
        assert!(p.exited_within(wd, Duration::from_secs(1)).is_some());
        assert_eq!(p.get(wd).wait().unwrap().code(), Some(CHILD_TERMINATED));
    }
}
