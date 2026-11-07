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
    a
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
    a.push(s("--jinja"));
    a.extend([s("--port"), port.to_string()]);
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

impl LlamaServer {
    /// Starts llama-server on `port` and waits up to 120 s for /health == 200.
    pub fn start(exe: &Path, args: &[String], port: u16, tier: Tier) -> Result<Self, String> {
        // CPU tier: hide the GPU from the CUDA build.
        let env: Vec<(String, String)> = if tier == Tier::Cpu {
            vec![(s("CUDA_VISIBLE_DEVICES"), String::new())]
        } else {
            vec![]
        };
        Self::start_with(exe, args, &env, port, Duration::from_secs(120))
    }

    pub fn start_with(
        exe: &Path,
        args: &[String],
        env: &[(String, String)],
        port: u16,
        timeout: Duration,
    ) -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let log_path =
            std::env::temp_dir().join(format!("vtext-llama-{port}-{}-{nanos}.log", std::process::id()));
        let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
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
            eprintln!("vtext: llama-server not tied to the app: {e}");
        }
        // From here on, Drop kills the child on any early return.
        let mut server = LlamaServer { child, port, log_path };
        let start = Instant::now();
        loop {
            if let Some(st) = server.child.try_wait().map_err(|e| e.to_string())? {
                return Err(format!(
                    "llama-server exited early ({st}):\n{}",
                    log_tail(&server.log_path)
                ));
            }
            if health_ok(port) {
                return Ok(server);
            }
            if start.elapsed() >= timeout {
                return Err(format!(
                    "llama-server not ready after {timeout:?}:\n{}",
                    log_tail(&server.log_path)
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// None while the process runs and accepts connections; otherwise what happened
    /// (exit status and log tail, or "not answering").
    pub fn dead_reason(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(st)) => Some(format!("llama-server exited ({st}):\n{}", log_tail(&self.log_path))),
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

    /// Simulates a crash (tests only).
    #[cfg(test)]
    pub fn kill_for_test(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.log_path);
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
        let srv = LlamaServer::start(&set.server_exe(), &asr_args(&set, tier, port), port, tier).unwrap();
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
        // No host-RAM prompt cache (default 8 GiB): it grows per request until allocations fail.
        for tier in [Tier::Gpu, Tier::GpuSmall, Tier::Cpu] {
            for a in [asr_args(&set(), tier, 1), llm_args(&set(), tier, 1)] {
                let i = a.iter().position(|x| x == "--cache-ram").expect("--cache-ram");
                assert_eq!(a[i + 1], "0");
            }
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

    /// A healthy fake llama-server (this test binary) on a free port.
    pub(crate) fn start_fake() -> Result<LlamaServer, String> {
        let port = pick_free_port().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().unwrap();
        let args: Vec<String> =
            ["--exact", "local::server::tests::fake_health_entry", "--nocapture"].iter().map(|s| s.to_string()).collect();
        let env = vec![("FAKE_HEALTH_PORT".to_string(), port.to_string())];
        LlamaServer::start_with(&exe, &args, &env, port, std::time::Duration::from_secs(30))
    }

    #[test]
    fn started_server_dies_with_the_app() {
        let srv = start_fake().unwrap();
        assert!(crate::platform::child_tied_to_app(&srv.child));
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
        let r = LlamaServer::start_with(&exe, &args, &env, 8, std::time::Duration::from_secs(1));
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
        let r = LlamaServer::start_with(&exe, &args, &[], 8, std::time::Duration::from_secs(20));
        let e = r.err().unwrap().to_string();
        assert!(e.contains("exited"), "{e}");
    }

    fn process_alive(pid: u32) -> bool {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    }
}
