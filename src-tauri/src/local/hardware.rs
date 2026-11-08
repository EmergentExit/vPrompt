//! Hardware tier detection (GPU vs CPU) for the local runtime.
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Minimum VRAM (MiB) of a single card to select the GPU tier: the spec's "about
/// 8 GB or more". 7.5 GiB, because nvidia-smi reports many 8 GB cards slightly
/// below 8192 (8188 is common); 6 GB cards can't hold both models.
pub const GPU_MIN_MIB: u64 = 7680;
/// Minimum VRAM (MiB) for the small-GPU tier: R2T2 (ASR) and Qwen3.5-2B both fit on a
/// 6-8 GB card, Gemma-4-E4B does not.
pub const GPU_SMALL_MIN_MIB: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tier {
    /// >= 7680 MiB: R2T2 and Gemma-4-E4B on the GPU.
    Gpu,
    /// 4096..7680 MiB: R2T2 and Qwen3.5-2B on the GPU.
    GpuSmall,
    Cpu,
}

/// Parses `nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits` output.
pub fn detect_tier(nvidia_smi_csv: Option<&str>) -> Tier {
    // The biggest single card decides (the servers do not span cards).
    let best = nvidia_smi_csv
        .and_then(|s| s.lines().filter_map(|l| l.trim().parse::<u64>().ok()).max())
        .unwrap_or(0);
    if best >= GPU_MIN_MIB {
        Tier::Gpu
    } else if best >= GPU_SMALL_MIN_MIB {
        Tier::GpuSmall
    } else {
        Tier::Cpu
    }
}

/// Chars of each recent agent turn in the struct prompt for this tier. The short budget was
/// measured on GpuSmall (and the CPU tier is smaller still); the >= 8 GB GPU tier keeps the
/// cloud-sized context because it cannot be measured on a 6 GB machine.
pub fn context_turn_chars(tier: Tier) -> usize {
    use vtext_core::context::vocab::{LOCAL_TURN_CHARS, TURN_CHARS};
    match tier {
        Tier::Gpu => TURN_CHARS,
        Tier::GpuSmall | Tier::Cpu => LOCAL_TURN_CHARS,
    }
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
        assert_eq!(detect_tier(Some("6144\n")), Tier::GpuSmall);
        assert_eq!(detect_tier(Some("7679\n")), Tier::GpuSmall);
        assert_eq!(detect_tier(Some("4095\n")), Tier::Cpu);
        assert_eq!(detect_tier(Some("7680\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("8188\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("8192\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("4096\n")), Tier::GpuSmall);
        assert_eq!(detect_tier(Some("2048\n")), Tier::Cpu);
        assert_eq!(detect_tier(None), Tier::Cpu);
        assert_eq!(detect_tier(Some("4096\n8192\n")), Tier::Gpu);
        assert_eq!(detect_tier(Some("2048\n6144\n")), Tier::GpuSmall);
        assert_eq!(detect_tier(Some("garbage")), Tier::Cpu);
    }

    #[test]
    fn context_turn_chars_per_tier() {
        // The short turns are only for the models measured with them (GpuSmall and CPU); the
        // spec's >= 8 GB GPU tier keeps the cloud-sized context.
        assert_eq!(context_turn_chars(Tier::Gpu), 1500);
        assert_eq!(context_turn_chars(Tier::GpuSmall), 400);
        assert_eq!(context_turn_chars(Tier::Cpu), 400);
    }
}
