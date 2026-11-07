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
    /// Directory holding `llama-server(.exe)` and its DLLs (not downloaded yet).
    pub server_dir: String,
}

/// Dev defaults: the locally validated model files.
impl Default for ModelUrls {
    fn default() -> Self {
        Self {
            asr_gguf: r"E:\项目\工具\models\r2t2-gguf\r2t2-Q4_K_M.gguf".into(),
            asr_mmproj: r"E:\项目\工具\models\r2t2-gguf\mmproj-r2t2-f16.gguf".into(),
            llm_gguf_gpu: DEV_GEMMA.into(),
            llm_gguf_gpu_small: DEV_GEMMA_E2B.into(),
            llm_gguf_cpu: r"E:\项目\工具\models\unsloth__Qwen3.5-2B-GGUF\Qwen3.5-2B-Q4_K_M.gguf".into(),
            server_dir: DEV_SERVER_DIR.into(),
        }
    }
}

impl ModelUrls {
    /// Source of the cleanup LLM for `tier`.
    pub fn llm_for(&self, tier: Tier) -> &str {
        match tier {
            Tier::Gpu => &self.llm_gguf_gpu,
            Tier::GpuSmall => &self.llm_gguf_gpu_small,
            Tier::Cpu => &self.llm_gguf_cpu,
        }
    }
}

/// Display name of the cleanup LLM for `tier`.
pub fn llm_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Gpu => "Gemma 4 E4B",
        Tier::GpuSmall => "Gemma 4 E2B",
        Tier::Cpu => "Qwen3.5-2B",
    }
}

/// Real download sources (not defaults yet: the R2T2 HF repo does not exist).
pub const HF_GEMMA_GPU_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf";
pub const HF_GEMMA_GPU_SMALL_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf";
pub const HF_QWEN_CPU_LLM: &str =
    "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf";
// R2T2 (ASR): TODO once the Hugging Face repo is published.

pub const DEV_SERVER_DIR: &str = r"E:\项目\工具\bin\llama-b12129";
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
            let u = ModelUrls::default();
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

/// Minimal license record; Task 14 embeds it in Settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
        assert_eq!(llm_label(Tier::GpuSmall), "Gemma 4 E2B");
        assert_eq!(llm_label(Tier::Gpu), "Gemma 4 E4B");
        assert_eq!(llm_label(Tier::Cpu), "Qwen3.5-2B");
        // Settings saved before the field existed get the default.
        let old: ModelUrls = serde_json::from_str(r#"{"llm_gguf_cpu": "x"}"#).unwrap();
        assert_eq!(old.llm_gguf_gpu_small, ModelUrls::default().llm_gguf_gpu_small);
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
