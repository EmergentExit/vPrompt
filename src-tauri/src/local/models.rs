//! Local model file locations, default sources and the license-acceptance record.
use super::hardware::Tier;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ModelSet {
    pub asr_gguf: PathBuf,
    pub asr_mmproj: PathBuf,
    pub llm_gguf: PathBuf,
    pub server_dir: PathBuf,
}

impl ModelSet {
    pub fn server_exe(&self) -> PathBuf {
        self.server_dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" })
    }
}

const SERVER_EXE: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// True for a regular file that can be executed (an exec bit on Unix).
fn is_executable_file(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else { return false };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Where llama-server is: the configured folder wins (returned as is, even when
/// the file is missing, so the user sees what was looked for); else the first
/// executable among `candidates`, else the first `llama-server` in `path_env`.
pub fn find_llama_server(
    configured: Option<&str>,
    candidates: &[PathBuf],
    path_env: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(dir) = configured.filter(|d| !d.trim().is_empty()) {
        return Some(Path::new(dir).join(SERVER_EXE));
    }
    if let Some(c) = candidates.iter().find(|c| is_executable_file(c)) {
        return Some(c.clone());
    }
    std::env::split_paths(&path_env?)
        .map(|d| d.join(SERVER_EXE))
        .find(|p| is_executable_file(p))
}

/// Well-known llama-server locations on macOS (Homebrew on Apple Silicon and
/// Intel, a user-local bin); empty elsewhere.
pub fn server_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut v = vec![PathBuf::from("/opt/homebrew/bin/llama-server"), PathBuf::from("/usr/local/bin/llama-server")];
        if let Some(home) = std::env::var_os("HOME") {
            v.push(PathBuf::from(home).join(".local/bin/llama-server"));
        }
        v
    }
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// The user-set server folder: non-empty and not the built-in dev default.
pub fn configured_server_dir(urls: &ModelUrls) -> Option<&str> {
    Some(urls.server_dir.as_str()).filter(|d| !d.trim().is_empty() && *d != DEV_SERVER_DIR)
}

/// Sources (URL, `file://` URL or plain path) for each model file. The cleanup
/// LLM is tier-specific: Gemma 4 E4B on the GPU tier, Gemma 4 E2B on the small-GPU
/// tier, Qwen3.5-2B on the CPU tier.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ModelUrls {
    pub asr_gguf: String,
    pub asr_mmproj: String,
    pub llm_gguf_gpu: String,
    pub llm_gguf_gpu_small: String,
    pub llm_gguf_cpu: String,
    /// Folder holding `llama-server(.exe)` chosen in Settings; empty = resolved
    /// (dev folder, Homebrew, or the downloaded runtime; see `backend::server_exe_path`).
    pub server_dir: String,
}

/// The official download sources (see `known_source` for their pins).
impl Default for ModelUrls {
    fn default() -> Self {
        Self {
            asr_gguf: HF_R2T2_ASR.into(),
            asr_mmproj: HF_R2T2_MMPROJ.into(),
            llm_gguf_gpu: HF_GEMMA_GPU_LLM.into(),
            llm_gguf_gpu_small: HF_GEMMA_GPU_SMALL_LLM.into(),
            llm_gguf_cpu: HF_QWEN_CPU_LLM.into(),
            server_dir: String::new(),
        }
    }
}

impl ModelUrls {
    /// The locally validated files on the developer PC (what v0.1.0 used as defaults).
    pub fn dev() -> Self {
        Self {
            asr_gguf: DEV_ASR.into(),
            asr_mmproj: DEV_MMPROJ.into(),
            llm_gguf_gpu: DEV_GEMMA.into(),
            llm_gguf_gpu_small: DEV_GEMMA_E2B.into(),
            llm_gguf_cpu: DEV_QWEN.into(),
            server_dir: DEV_SERVER_DIR.into(),
        }
    }

    /// Settings saved by v0.1.0 stored the dev paths as values. A field still
    /// equal to its dev path whose file (folder for `server_dir`) does not exist
    /// here takes the official default. Returns the repaired field names.
    pub fn repair_stale_dev(&mut self, exists: impl Fn(&Path) -> bool) -> Vec<&'static str> {
        let def = ModelUrls::default();
        let dev = ModelUrls::dev();
        let mut fixed = Vec::new();
        let fields: [(&'static str, &mut String, String, String); 6] = [
            ("asr_gguf", &mut self.asr_gguf, dev.asr_gguf, def.asr_gguf),
            ("asr_mmproj", &mut self.asr_mmproj, dev.asr_mmproj, def.asr_mmproj),
            ("llm_gguf_gpu", &mut self.llm_gguf_gpu, dev.llm_gguf_gpu, def.llm_gguf_gpu),
            ("llm_gguf_gpu_small", &mut self.llm_gguf_gpu_small, dev.llm_gguf_gpu_small, def.llm_gguf_gpu_small),
            ("llm_gguf_cpu", &mut self.llm_gguf_cpu, dev.llm_gguf_cpu, def.llm_gguf_cpu),
            ("server_dir", &mut self.server_dir, dev.server_dir, def.server_dir),
        ];
        for (name, value, dev_value, default) in fields {
            if *value == dev_value && !exists(Path::new(&dev_value)) {
                *value = default;
                fixed.push(name);
            }
        }
        fixed
    }

    /// Source of the cleanup LLM for `tier`.
    pub fn llm_for(&self, tier: Tier) -> &str {
        match tier {
            Tier::Gpu => &self.llm_gguf_gpu,
            Tier::GpuSmall => &self.llm_gguf_gpu_small,
            Tier::Cpu => &self.llm_gguf_cpu,
        }
    }
}

/// Official download sources. R2T2: NetEase Youdao's own GGUF release (checked
/// 2026-11-29 against our conversion on the 12 test clips: 10/12 identical).
pub const HF_R2T2_ASR: &str =
    "https://huggingface.co/netease-youdao/Confucius4-R2T2-GGUF/resolve/main/Confucius4-R2T2-Q4_K_M.gguf";
pub const HF_R2T2_MMPROJ: &str =
    "https://huggingface.co/netease-youdao/Confucius4-R2T2-GGUF/resolve/main/mmproj-Confucius4-R2T2-f16.gguf";
pub const HF_GEMMA_GPU_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf";
pub const HF_GEMMA_GPU_SMALL_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf";
pub const HF_QWEN_CPU_LLM: &str =
    "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf";

/// A pinned download: its sha256 (hex) and size in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    pub sha256: &'static str,
    pub size: u64,
}

/// sha256 = the Hugging Face LFS oid / GitHub asset digest, read 2026-11-29.
const PINS: [(&str, Pin); 5] = [
    (HF_R2T2_ASR, Pin { sha256: "fa3cb46c8c3a66a58812b9098ba6e96a0266d4e8c9b3cf5ba34432fd2f9f6466", size: 1_107_404_736 }),
    (HF_R2T2_MMPROJ, Pin { sha256: "0057b28b8814e431a28e3d1002343eef2d1676bbf8b0625351ae4550ac4e595d", size: 641_773_984 }),
    (HF_GEMMA_GPU_LLM, Pin { sha256: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87", size: 4_977_171_584 }),
    (HF_GEMMA_GPU_SMALL_LLM, Pin { sha256: "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8", size: 3_106_738_272 }),
    (HF_QWEN_CPU_LLM, Pin { sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223", size: 1_280_835_840 }),
];

/// The pin of an official model source; None for other (user-set) sources.
pub fn known_source(url: &str) -> Option<Pin> {
    PINS.iter().find(|(u, _)| *u == url).map(|(_, p)| *p)
}

pub const DEV_SERVER_DIR: &str = r"E:\项目\工具\bin\llama-b12129";
pub const DEV_ASR: &str = r"E:\项目\工具\models\r2t2-gguf\r2t2-Q4_K_M.gguf";
pub const DEV_MMPROJ: &str = r"E:\项目\工具\models\r2t2-gguf\mmproj-r2t2-f16.gguf";
pub const DEV_QWEN: &str = r"E:\项目\工具\models\unsloth__Qwen3.5-2B-GGUF\Qwen3.5-2B-Q4_K_M.gguf";
/// Dev model root; used as a display/fallback folder when the per-user default
/// does not exist yet (see `backend::resolve_models_dir`).
pub const DEV_MODELS_DIR: &str = r"E:\项目\工具\models";
pub const DEV_GEMMA: &str =
    r"E:\项目\工具\models\unsloth__gemma-4-E4B-it-GGUF\gemma-4-E4B-it-Q4_K_M.gguf";
pub const DEV_GEMMA_E2B: &str =
    r"E:\项目\工具\models\unsloth__gemma-4-E2B-it-GGUF\gemma-4-E2B-it-Q4_K_M.gguf";

/// Where the models for a tier live. `models_dir` is None in dev: the local
/// validated files are used directly; otherwise files sit under `models_dir`.
/// Cleanup LLM: Gemma 4 E4B (GPU), Gemma 4 E2B (small GPU), Qwen3.5-2B (CPU).
pub fn models_for(tier: Tier, models_dir: Option<&Path>, server_dir: Option<&Path>) -> ModelSet {
    let server_dir = server_dir.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(DEV_SERVER_DIR));
    match models_dir {
        None => {
            let u = ModelUrls::dev();
            ModelSet {
                asr_gguf: PathBuf::from(&u.asr_gguf),
                asr_mmproj: PathBuf::from(&u.asr_mmproj),
                llm_gguf: PathBuf::from(u.llm_for(tier)),
                server_dir,
            }
        }
        Some(dir) => ModelSet {
            asr_gguf: dir.join("r2t2-Q4_K_M.gguf"),
            asr_mmproj: dir.join("mmproj-r2t2-f16.gguf"),
            llm_gguf: dir.join(match tier {
                Tier::Gpu => "gemma-4-E4B-it-Q4_K_M.gguf",
                Tier::GpuSmall => "gemma-4-E2B-it-Q4_K_M.gguf",
                Tier::Cpu => "Qwen3.5-2B-Q4_K_M.gguf",
            }),
            server_dir,
        },
    }
}

/// Minimal license record; Task 14 embeds it in Settings. Missing fields default
/// (an empty hash never matches, so such a record is not an acceptance).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LicenseAcceptance {
    pub accepted_at: u64,
    pub license_sha256: String,
}

pub fn license_sha256(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// True if the recorded acceptance matches the current license text.
pub fn license_accepted(rec: &Option<LicenseAcceptance>, license_text: &str) -> bool {
    rec.as_ref().is_some_and(|r| r.license_sha256 == license_sha256(license_text))
}

pub fn record_acceptance(rec: &mut Option<LicenseAcceptance>, license_text: &str, now_unix: u64) {
    *rec = Some(LicenseAcceptance { accepted_at: now_unix, license_sha256: license_sha256(license_text) });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn models_for_tiers() {
        let g = models_for(Tier::Gpu, None, None);
        assert!(g.llm_gguf.to_string_lossy().contains("gemma"));
        let c = models_for(Tier::Cpu, Some(Path::new("m")), None);
        assert!(c.llm_gguf.to_string_lossy().contains("Qwen"));
        let c = models_for(Tier::Cpu, None, None);
        assert!(c.llm_gguf.to_string_lossy().contains("Qwen3.5-2B"));
        // The small-GPU tier runs Gemma 4 E2B on the GPU (e2e: more names, fewer suspect results than Qwen3.5-2B).
        let s = models_for(Tier::GpuSmall, None, None);
        assert!(s.llm_gguf.to_string_lossy().contains("gemma-4-E2B"), "{:?}", s.llm_gguf);
        assert_eq!(s.asr_gguf, g.asr_gguf);
        let s = models_for(Tier::GpuSmall, Some(Path::new("m")), None);
        assert_eq!(s.llm_gguf, Path::new("m").join("gemma-4-E2B-it-Q4_K_M.gguf"));
        let u = ModelUrls::default();
        assert!(u.llm_for(Tier::GpuSmall).contains("gemma-4-E2B"));
        // Settings saved before the field existed get the default.
        let old: ModelUrls = serde_json::from_str(r#"{"llm_gguf_cpu": "x"}"#).unwrap();
        assert_eq!(old.llm_gguf_gpu_small, ModelUrls::default().llm_gguf_gpu_small);
    }

    #[test]
    fn default_sources_are_official_https_with_pins() {
        let u = ModelUrls::default();
        let all = [&u.asr_gguf, &u.asr_mmproj, &u.llm_gguf_gpu, &u.llm_gguf_gpu_small, &u.llm_gguf_cpu];
        for url in all {
            assert!(url.starts_with("https://huggingface.co/"), "{url}");
            let pin = known_source(url).unwrap_or_else(|| panic!("no pin for {url}"));
            assert_eq!(pin.sha256.len(), 64, "{url}");
            assert!(pin.size > 100_000_000, "{url}");
        }
        assert!(u.asr_gguf.contains("netease-youdao/Confucius4-R2T2-GGUF"));
        // llama-server is resolved, not configured, by default.
        assert_eq!(u.server_dir, "");
        assert!(known_source("https://example.com/x.gguf").is_none());
    }

    #[test]
    fn dev_set_keeps_the_local_files() {
        let d = ModelUrls::dev();
        assert_eq!(d.asr_gguf, DEV_ASR);
        assert_eq!(d.llm_gguf_gpu_small, DEV_GEMMA_E2B);
        assert_eq!(d.server_dir, DEV_SERVER_DIR);
        let g = models_for(Tier::Gpu, None, None);
        assert_eq!(g.asr_gguf, Path::new(DEV_ASR));
    }

    #[test]
    fn stale_dev_paths_become_the_official_sources() {
        // Settings saved by v0.1.0 hold the dev paths; on a machine without them
        // each field falls back to the official source.
        let mut u = ModelUrls::dev();
        u.llm_gguf_cpu = r"D:\mine\qwen.gguf".into(); // the user's own choice: kept
        let fixed = u.repair_stale_dev(|_| false);
        let def = ModelUrls::default();
        assert_eq!(u.asr_gguf, def.asr_gguf);
        assert_eq!(u.asr_mmproj, def.asr_mmproj);
        assert_eq!(u.llm_gguf_gpu, def.llm_gguf_gpu);
        assert_eq!(u.llm_gguf_gpu_small, def.llm_gguf_gpu_small);
        assert_eq!(u.llm_gguf_cpu, r"D:\mine\qwen.gguf");
        assert_eq!(u.server_dir, "");
        assert_eq!(fixed, vec!["asr_gguf", "asr_mmproj", "llm_gguf_gpu", "llm_gguf_gpu_small", "server_dir"]);

        // On the developer PC the files exist: nothing changes.
        let mut u = ModelUrls::dev();
        assert!(u.repair_stale_dev(|_| true).is_empty());
        assert_eq!(u, ModelUrls::dev());
    }

    #[test]
    fn license_roundtrip() {
        let mut acc: Option<LicenseAcceptance> = None;
        assert!(!license_accepted(&acc, "text v1"));
        record_acceptance(&mut acc, "text v1", 123);
        assert!(license_accepted(&acc, "text v1"));
        assert!(!license_accepted(&acc, "text v2"));
    }
}

#[cfg(all(test, unix))]
mod find_server_tests {
    use super::*;

    fn exe(dir: &Path, name: &str, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p
    }

    #[test]
    fn configured_server_dir_wins() {
        let d = tempfile::tempdir().unwrap();
        let cand = exe(d.path(), "llama-server", 0o755);
        let got = find_llama_server(Some("/my/dir"), &[cand], None);
        assert_eq!(got, Some(PathBuf::from("/my/dir").join(SERVER_EXE)));
        // An empty setting is not a configuration.
        let cand = d.path().join("llama-server");
        assert_eq!(find_llama_server(Some(" "), std::slice::from_ref(&cand), None), Some(cand));
    }

    #[test]
    fn homebrew_candidate_found() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("nope");
        let plain = exe(d.path(), "no-exec-bit", 0o644);
        let good = exe(d.path(), "llama-server", 0o755);
        let got = find_llama_server(None, &[missing, plain, good.clone()], None);
        assert_eq!(got, Some(good));
    }

    #[test]
    fn path_lookup_used_last() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let on_path = exe(&bin, "llama-server", 0o755);
        let path_env = std::env::join_paths([d.path().join("empty"), bin]).unwrap();
        assert_eq!(find_llama_server(None, &[], Some(path_env.clone())), Some(on_path));
        // A candidate beats PATH.
        let cand = exe(d.path(), "llama-server", 0o755);
        assert_eq!(find_llama_server(None, std::slice::from_ref(&cand), Some(path_env)), Some(cand));
    }

    #[test]
    fn nothing_found_is_none() {
        let d = tempfile::tempdir().unwrap();
        let path_env = std::env::join_paths([d.path()]).unwrap();
        assert_eq!(find_llama_server(None, &[d.path().join("x")], Some(path_env)), None);
        assert_eq!(find_llama_server(None, &[], None), None);
    }

    #[test]
    fn default_dev_dir_is_not_configured() {
        let mut u = ModelUrls::default();
        assert_eq!(configured_server_dir(&u), None);
        u.server_dir = "/opt/x".into();
        assert_eq!(configured_server_dir(&u), Some("/opt/x"));
        u.server_dir = String::new();
        assert_eq!(configured_server_dir(&u), None);
    }
}
