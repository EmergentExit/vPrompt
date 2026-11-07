//! Hardware tier detection (GPU vs CPU) for the local runtime.
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Minimum VRAM (MiB) of a single card to select the GPU tier: the spec's "about
/// 8 GB or more". 7.5 GiB, because nvidia-smi reports many 8 GB cards slightly
/// below 8192 (8188 is common); 6 GB cards can't hold both models.
pub const GPU_MIN_MIB: u64 = 7680;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tier {
    Gpu,
    Cpu,
}

/// Parses `nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits` output.
pub fn detect_tier(nvidia_smi_csv: Option<&str>) -> Tier {
    let has_big = nvidia_smi_csv
        .map(|s| {
            s.lines()
                .filter_map(|l| l.trim().parse::<u64>().ok())
                .any(|mib| mib >= GPU_MIN_MIB)
        })
        .unwrap_or(false);
    if has_big { Tier::Gpu } else { Tier::Cpu }
}

/// Runs nvidia-smi (hidden window, 5 s timeout). None on any failure.
pub fn query_nvidia_smi() -> Option<String> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        stdout.read_to_string(&mut s).ok().map(|_| s)
    });
    let start = Instant::now();
    loop {
        match child.try_wait().ok()? {
            Some(st) if st.success() => return reader.join().ok().flatten(),
            Some(_) => return None,
            None if start.elapsed() > Duration::from_secs(5) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

pub fn current_tier() -> Tier {
    detect_tier(query_nvidia_smi().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tier_from_csv() {
        // "About 8 GB or more": 8 GB cards report a little under 8192 MiB.
        assert_eq!(detect_tier(Some("6144\n")), Tier::Cpu);
        assert_eq!(detect_tier(Some("7679\n")), Tier::Cpu);
        assert_eq!(detect_tier(Some("7680\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("8188\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("8192\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("4096\n")), Tier::Cpu);
        assert_eq!(detect_tier(None), Tier::Cpu);
        assert_eq!(detect_tier(Some("4096\n8192\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("garbage")), Tier::Cpu);
    }
}
