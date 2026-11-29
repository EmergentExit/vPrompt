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
    /// >= 7680 MiB: the full-quality setup on the GPU.
    Gpu,
    /// 4096..7680 MiB: the low-memory GPU setup.
    GpuSmall,
    Cpu,
}

impl Tier {
    pub fn as_pref(self) -> LocalTierPref {
        match self {
            Tier::Gpu => LocalTierPref::Gpu,
            Tier::GpuSmall => LocalTierPref::GpuSmall,
            Tier::Cpu => LocalTierPref::Cpu,
        }
    }
}

/// The user's local-setup choice; "auto" = the best setup this machine can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalTierPref {
    #[default]
    Auto,
    Gpu,
    GpuSmall,
    Cpu,
}

/// Largest single-card VRAM in the nvidia-smi CSV (0 when unparsable).
pub fn vram_from_csv(nvidia_smi_csv: Option<&str>) -> u64 {
    nvidia_smi_csv
        .and_then(|s| s.lines().filter_map(|l| l.trim().parse::<u64>().ok()).max())
        .unwrap_or(0)
}

/// Parses `nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits` output.
pub fn detect_tier(nvidia_smi_csv: Option<&str>) -> Tier {
    best_tier(vram_from_csv(nvidia_smi_csv))
}

/// The best setup for this much VRAM.
pub fn best_tier(vram_mib: u64) -> Tier {
    if vram_mib >= GPU_MIN_MIB {
        Tier::Gpu
    } else if vram_mib >= GPU_SMALL_MIN_MIB {
        Tier::GpuSmall
    } else {
        Tier::Cpu
    }
}

/// Whether a setup can run on this much VRAM. The CPU setup always can.
pub fn tier_available(tier: Tier, vram_mib: u64) -> bool {
    match tier {
        Tier::Gpu => vram_mib >= GPU_MIN_MIB,
        Tier::GpuSmall => vram_mib >= GPU_SMALL_MIN_MIB,
        Tier::Cpu => true,
    }
}

/// Honours `pref` when runnable, else falls back to the best runnable setup.
/// Returns whether it fell back (the caller logs it).
pub fn choose_tier(pref: LocalTierPref, vram_mib: u64) -> (Tier, bool) {
    let want = match pref {
        LocalTierPref::Auto => return (best_tier(vram_mib), false),
        LocalTierPref::Gpu => Tier::Gpu,
        LocalTierPref::GpuSmall => Tier::GpuSmall,
        LocalTierPref::Cpu => Tier::Cpu,
    };
    if tier_available(want, vram_mib) {
        (want, false)
    } else {
        (best_tier(vram_mib), true)
    }
}

/// Settings save: the preference to store and the setup to run now. An
/// unrunnable choice falls back for this run only (the caller logs it) and is
/// kept: VRAM may be unknown this session (nvidia-smi failed) or the GPU unplugged.
pub fn saved_setup(pref: LocalTierPref, vram_mib: u64) -> (LocalTierPref, Tier, bool) {
    let (tier, fell_back) = choose_tier(pref, vram_mib);
    (pref, tier, fell_back)
}

/// Chars of each recent agent turn in the struct prompt for this tier. The short budget was
/// measured on GpuSmall (and the CPU tier is smaller still); the >= 8 GB GPU tier keeps the
/// cloud-sized context because it cannot be measured on a 6 GB machine.
pub fn context_turn_chars(tier: Tier) -> usize {
    use vprompt_core::context::vocab::{LOCAL_TURN_CHARS, NO_PROMPT_CONTEXT, TURN_CHARS};
    match tier {
        Tier::Gpu => TURN_CHARS,
        // CPU-only Mac: reading 3-4k context tokens took 20-37 s per utterance; without
        // context the warm prompt prefix is reused and an utterance takes ~2.5-3.5 s.
        Tier::Cpu if cfg!(target_os = "macos") => NO_PROMPT_CONTEXT,
        Tier::GpuSmall | Tier::Cpu => LOCAL_TURN_CHARS,
    }
}

/// Runs nvidia-smi (hidden window, 5 s timeout). None on any failure.
pub fn query_nvidia_smi() -> Option<String> {
    run_smi(std::path::Path::new("nvidia-smi"), Duration::from_secs(5))
}

/// `program` with the memory query; None on spawn failure, non-zero exit or timeout.
fn run_smi(program: &std::path::Path, timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(program);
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
            None if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// What the default Metal device reports (macOS reads it in `platform::macos::metal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetalInfo {
    pub unified_memory: bool,
    /// `recommendedMaxWorkingSetSize`, bytes.
    pub recommended_max_working_set: u64,
}

/// "VRAM" in MiB from Metal: the recommended working set on unified-memory
/// Macs (Apple Silicon); 0 without Metal or on a discrete GPU (CPU tier).
pub fn vram_from_metal(info: Option<MetalInfo>) -> u64 {
    match info {
        Some(m) if m.unified_memory => m.recommended_max_working_set / (1024 * 1024),
        _ => 0,
    }
}

/// "VRAM" for tiering on a Mac with CPU architecture `arch`: only Apple Silicon
/// counts. Intel integrated GPUs report unified memory as well, but the x64
/// llama-server runtime has no Metal backend, so an Intel Mac is always CPU.
pub fn mac_vram(arch: &str, info: Option<MetalInfo>) -> u64 {
    if arch == "aarch64" { vram_from_metal(info) } else { 0 }
}

#[cfg(not(target_os = "macos"))]
pub fn current_tier() -> Tier {
    detect_tier(query_nvidia_smi().as_deref())
}

/// Detected VRAM in MiB (0 when nvidia-smi is unavailable).
#[cfg(not(target_os = "macos"))]
pub fn vram_mib_now() -> u64 {
    vram_from_csv(query_nvidia_smi().as_deref())
}

#[cfg(target_os = "macos")]
pub fn current_tier() -> Tier {
    best_tier(vram_mib_now())
}

/// Detected "VRAM" in MiB from Metal (0 without Metal).
#[cfg(target_os = "macos")]
pub fn vram_mib_now() -> u64 {
    mac_vram(std::env::consts::ARCH, crate::platform::macos::metal::metal_info())
}

#[cfg(test)]
mod tests {
    use super::*;
    const GIB: u64 = 1024 * 1024 * 1024;
    fn unified(bytes: u64) -> Option<MetalInfo> {
        Some(MetalInfo { unified_memory: true, recommended_max_working_set: bytes })
    }

    #[test]
    fn metal_unified_16g_is_gpu() {
        // 16 GiB Mac: working set ~10.7 GiB.
        let mib = vram_from_metal(unified(GIB * 107 / 10));
        assert_eq!(best_tier(mib), Tier::Gpu);
    }

    #[test]
    fn metal_unified_8g_is_gpu_small() {
        let mib = vram_from_metal(unified(GIB * 53 / 10));
        assert_eq!(best_tier(mib), Tier::GpuSmall);
    }

    #[test]
    fn metal_discrete_is_cpu() {
        let info = MetalInfo { unified_memory: false, recommended_max_working_set: 16 * GIB };
        assert_eq!(vram_from_metal(Some(info)), 0);
        assert_eq!(best_tier(vram_from_metal(Some(info))), Tier::Cpu);
    }

    #[test]
    fn no_metal_is_cpu() {
        assert_eq!(best_tier(vram_from_metal(None)), Tier::Cpu);
    }

    #[test]
    fn intel_mac_is_cpu_even_with_unified_memory() {
        // Intel integrated GPUs report unified memory too, but the x64
        // llama-server runtime has no Metal backend: a GPU tier would only
        // download a bigger model and run it on the CPU.
        let info = unified(GIB * 107 / 10);
        assert_eq!(mac_vram("x86_64", info), 0);
        assert_eq!(best_tier(mac_vram("x86_64", info)), Tier::Cpu);
        assert_eq!(mac_vram("aarch64", info), vram_from_metal(info));
        assert_eq!(best_tier(mac_vram("aarch64", info)), Tier::Gpu);
    }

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
    fn setup_availability_and_default_pre_selection() {
        for (mib, best) in [
            (0, Tier::Cpu),
            (4095, Tier::Cpu),
            (4096, Tier::GpuSmall),
            (6144, Tier::GpuSmall),
            (7679, Tier::GpuSmall),
            (7680, Tier::Gpu),
            (8192, Tier::Gpu),
        ] {
            assert_eq!(best_tier(mib), best, "{mib} MiB");
            assert!(tier_available(Tier::Cpu, mib));
            assert_eq!(tier_available(Tier::GpuSmall, mib), mib >= 4096, "{mib} MiB");
            assert_eq!(tier_available(Tier::Gpu, mib), mib >= 7680, "{mib} MiB");
            assert_eq!(choose_tier(LocalTierPref::Auto, mib), (best, false));
        }
    }

    #[test]
    fn persisted_preference_is_honoured_and_falls_back_when_unrunnable() {
        // Each explicit choice is kept when it can run.
        assert_eq!(choose_tier(LocalTierPref::Gpu, 8192), (Tier::Gpu, false));
        assert_eq!(choose_tier(LocalTierPref::GpuSmall, 6144), (Tier::GpuSmall, false));
        assert_eq!(choose_tier(LocalTierPref::Cpu, 8192), (Tier::Cpu, false));
        // Unrunnable choices fall back to the best runnable setup.
        assert_eq!(choose_tier(LocalTierPref::Gpu, 6144), (Tier::GpuSmall, true));
        assert_eq!(choose_tier(LocalTierPref::Gpu, 2048), (Tier::Cpu, true));
        assert_eq!(choose_tier(LocalTierPref::GpuSmall, 2048), (Tier::Cpu, true));
        // The CPU setup is always runnable, even on a strong GPU.
        assert_eq!(choose_tier(LocalTierPref::Cpu, 0), (Tier::Cpu, false));
    }

    /// A stand-in nvidia-smi (a .cmd script) in a temp folder.
    fn fake_smi(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
        let p = dir.join("nvidia-smi.cmd");
        std::fs::write(&p, format!("@echo off
{body}
")).unwrap();
        p
    }

    #[cfg(windows)]
    #[test]
    fn fake_nvidia_smi_outputs() {
        let d = tempfile::tempdir().unwrap();
        let t = Duration::from_secs(5);
        let tier = |body: &str| detect_tier(run_smi(&fake_smi(d.path(), body), t).as_deref());
        assert_eq!(tier("echo 8188"), Tier::Gpu);
        assert_eq!(tier("echo 6144"), Tier::GpuSmall);
        // Two cards: the larger one decides.
        assert_eq!(tier("echo 2048& echo 8192"), Tier::Gpu);
        // Garbled / N/A / units / error text: CPU, no panic.
        assert_eq!(tier("echo [N/A]& echo No devices were found"), Tier::Cpu);
        assert_eq!(tier("echo 8188 MiB"), Tier::Cpu);
        assert_eq!(tier("echo."), Tier::Cpu);
        // Failure exit code: CPU.
        assert_eq!(tier("echo 8188& exit /b 9"), Tier::Cpu);
        // Missing program: CPU.
        assert_eq!(detect_tier(run_smi(&d.path().join("missing.exe"), t).as_deref()), Tier::Cpu);
    }

    #[cfg(windows)]
    #[test]
    fn slow_nvidia_smi_times_out() {
        let d = tempfile::tempdir().unwrap();
        let p = fake_smi(d.path(), "ping -n 6 127.0.0.1 >nul& echo 8188");
        let start = Instant::now();
        assert_eq!(run_smi(&p, Duration::from_millis(500)), None);
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    /// Live: the real nvidia-smi on this machine.
    #[test]
    #[ignore]
    fn real_nvidia_smi() {
        let start = Instant::now();
        let out = query_nvidia_smi();
        println!("nvidia-smi {:?} in {:?} -> {} MiB, {:?}", out, start.elapsed(), vram_from_csv(out.as_deref()), detect_tier(out.as_deref()));
        for pref in [LocalTierPref::Auto, LocalTierPref::Gpu, LocalTierPref::GpuSmall, LocalTierPref::Cpu] {
            println!("  pref {pref:?} -> {:?}", choose_tier(pref, vram_from_csv(out.as_deref())));
        }
    }

    #[test]
    fn saving_settings_keeps_an_unrunnable_choice() {
        // nvidia-smi failed this session (0 MiB) or the eGPU is unplugged: the CPU
        // setup runs now, but saving any other setting must not erase the choice.
        assert_eq!(saved_setup(LocalTierPref::GpuSmall, 0), (LocalTierPref::GpuSmall, Tier::Cpu, true));
        assert_eq!(saved_setup(LocalTierPref::Gpu, 6144), (LocalTierPref::Gpu, Tier::GpuSmall, true));
        assert_eq!(saved_setup(LocalTierPref::GpuSmall, 8192), (LocalTierPref::GpuSmall, Tier::GpuSmall, false));
        assert_eq!(saved_setup(LocalTierPref::Auto, 6144), (LocalTierPref::Auto, Tier::GpuSmall, false));
    }

    #[test]
    fn context_turn_chars_per_tier() {
        // The short turns are only for the models measured with them (GpuSmall and CPU); the
        // spec's >= 8 GB GPU tier keeps the cloud-sized context.
        assert_eq!(context_turn_chars(Tier::Gpu), 1500);
        assert_eq!(context_turn_chars(Tier::GpuSmall), 400);
        // macOS CPU tier: no prompt context (3-4k context tokens took 20-37 s on a CPU-only Mac).
        let cpu = if cfg!(target_os = "macos") { vprompt_core::context::vocab::NO_PROMPT_CONTEXT } else { 400 };
        assert_eq!(context_turn_chars(Tier::Cpu), cpu);
    }
}
