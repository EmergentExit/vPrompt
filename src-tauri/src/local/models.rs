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

/// Folder name of the bundled llama-server build for this CPU.
pub const BUNDLED_ARCH: &str = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };

/// The llama-server shipped with the app (`tools/macos/fetch-llama.sh`):
/// `Contents/Resources/llama/<arch>/` next to `Contents/MacOS/<exe>` in the
/// bundle, `llama/<arch>/` next to the executable in a dev build.
pub fn bundled_server_candidates(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else { return Vec::new() };
    let rel = Path::new("llama").join(BUNDLED_ARCH).join(SERVER_EXE);
    let mut v: Vec<PathBuf> = dir.parent().map(|contents| contents.join("Resources").join(&rel)).into_iter().collect();
    v.push(dir.join(&rel));
    v
}

/// llama-server locations on macOS, in order: the copy inside the app, then
/// Homebrew (Apple Silicon, Intel) and a user-local bin; empty elsewhere.
pub fn server_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut v = std::env::current_exe().map(|e| bundled_server_candidates(&e)).unwrap_or_default();
        v.extend([PathBuf::from("/opt/homebrew/bin/llama-server"), PathBuf::from("/usr/local/bin/llama-server")]);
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
    /// Directory holding `llama-server(.exe)` and its DLLs (not downloaded yet).
    pub server_dir: String,
}

/// Defaults. macOS: the public download sources (a fresh install downloads
/// everything; llama-server ships inside the app). Elsewhere: the locally
/// validated dev files.
impl Default for ModelUrls {
    #[cfg(target_os = "macos")]
    fn default() -> Self {
        Self {
            asr_gguf: R2T2_GGUF_URL.into(),
            asr_mmproj: R2T2_MMPROJ_URL.into(),
            llm_gguf_gpu: HF_GEMMA_GPU_LLM.into(),
            llm_gguf_gpu_small: HF_GEMMA_GPU_SMALL_LLM.into(),
            llm_gguf_cpu: HF_QWEN_CPU_LLM.into(),
            server_dir: String::new(),
        }
    }

    #[cfg(not(target_os = "macos"))]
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

/// Public download sources (the macOS defaults). The R2T2 GGUF conversion is
/// attached to a release of the public vPrompt-models repository.
pub const R2T2_GGUF_URL: &str =
    "https://github.com/EmergentExit/vPrompt-models/releases/download/r2t2-gguf-v1/r2t2-Q4_K_M.gguf";
pub const R2T2_MMPROJ_URL: &str =
    "https://github.com/EmergentExit/vPrompt-models/releases/download/r2t2-gguf-v1/mmproj-r2t2-f16.gguf";
pub const HF_GEMMA_GPU_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf";
pub const HF_GEMMA_GPU_SMALL_LLM: &str =
    "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf";
pub const HF_QWEN_CPU_LLM: &str =
    "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf";

/// SHA-256 of the files behind the public sources, by file name. A download of
/// one of these names is verified; other sources (dev paths) are not.
const KNOWN_SHA256: [(&str, &str); 5] = [
    ("r2t2-Q4_K_M.gguf", "f8c645af52035f72312546098b002d0a1503f2b420f2b3ca2c46a8886c5a80f4"),
    ("mmproj-r2t2-f16.gguf", "243ce90f428784e7f786eb50c1631fdcd11e09c9d357053dd4535565956a9b6d"),
    ("gemma-4-E4B-it-Q4_K_M.gguf", "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87"),
    ("gemma-4-E2B-it-Q4_K_M.gguf", "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8"),
    ("Qwen3.5-2B-Q4_K_M.gguf", "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223"),
];

/// Expected SHA-256 for an http(s) source whose file name is a known model.
pub fn known_sha256(url: &str) -> Option<&'static str> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let name = url.rsplit('/').next()?;
    KNOWN_SHA256.iter().find(|(n, _)| *n == name).map(|(_, h)| *h)
}

/// Hugging Face sources also have a mirror (huggingface.co is often blocked in
/// mainland China); the same path on hf-mirror.com serves the same bytes.
pub fn mirror_url(url: &str) -> Option<String> {
    url.strip_prefix("https://huggingface.co/").map(|rest| format!("https://hf-mirror.com/{rest}"))
}

/// macOS: a saved source that is a Windows dev default (settings written by an
/// earlier build) is replaced by the public default. True when changed.
pub fn replace_dev_defaults(u: &mut ModelUrls) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let def = ModelUrls::default();
    let dev = |v: &str| v.starts_with(r"E:\");
    let mut changed = false;
    for (cur, d) in [
        (&mut u.asr_gguf, &def.asr_gguf),
        (&mut u.asr_mmproj, &def.asr_mmproj),
        (&mut u.llm_gguf_gpu, &def.llm_gguf_gpu),
        (&mut u.llm_gguf_gpu_small, &def.llm_gguf_gpu_small),
        (&mut u.llm_gguf_cpu, &def.llm_gguf_cpu),
        (&mut u.server_dir, &def.server_dir),
    ] {
        if dev(cur) {
            *cur = d.clone();
            changed = true;
        }
    }
    changed
}

pub const DEV_SERVER_DIR: &str = r"E:\项目\工具\bin\llama-b12129";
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
    fn bundled_server_is_looked_for_in_the_app_resources_first() {
        let exe = Path::new("/Applications/vPrompt.app/Contents/MacOS/vprompt");
        let v = bundled_server_candidates(exe);
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
        assert_eq!(v[0], Path::new("/Applications/vPrompt.app/Contents/Resources/llama").join(arch).join(SERVER_EXE));
        assert_eq!(v[1], Path::new("/Applications/vPrompt.app/Contents/MacOS/llama").join(arch).join(SERVER_EXE));
    }

    #[test]
    fn bundled_server_wins_over_homebrew_but_not_over_the_configured_folder() {
        let d = tempfile::tempdir().unwrap();
        let mk = |rel: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };
        let bundled = mk(&format!("app/Contents/Resources/llama/{BUNDLED_ARCH}/{SERVER_EXE}"));
        let brew = mk(&format!("brew/{SERVER_EXE}"));
        let mut c = bundled_server_candidates(&d.path().join("app/Contents/MacOS/vprompt"));
        c.push(brew.clone());
        assert_eq!(find_llama_server(None, &c, None), Some(bundled.clone()));
        // A placeholder (not executable) is skipped.
        let ph = d.path().join("ph/llama-server");
        std::fs::create_dir_all(ph.parent().unwrap()).unwrap();
        std::fs::write(&ph, b"").unwrap();
        #[cfg(unix)]
        assert_eq!(find_llama_server(None, &[ph, brew.clone()], None), Some(brew));
        let conf = d.path().join("mine");
        assert_eq!(find_llama_server(Some(conf.to_str().unwrap()), &c, None), Some(conf.join(SERVER_EXE)));
    }

    #[test]
    fn known_hashes_and_mirror() {
        assert_eq!(known_sha256(R2T2_GGUF_URL).map(str::len), Some(64));
        assert!(known_sha256(R2T2_MMPROJ_URL).is_some());
        for u in [HF_GEMMA_GPU_LLM, HF_GEMMA_GPU_SMALL_LLM, HF_QWEN_CPU_LLM] {
            assert!(known_sha256(u).is_some(), "{u}");
        }
        // Local paths are never checked (dev files may differ).
        assert_eq!(known_sha256(r"E:\m\Qwen3.5-2B-Q4_K_M.gguf"), None);
        assert_eq!(known_sha256("https://example.com/other.gguf"), None);
        assert_eq!(
            mirror_url(HF_QWEN_CPU_LLM).as_deref(),
            Some("https://hf-mirror.com/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf")
        );
        assert_eq!(mirror_url(R2T2_GGUF_URL), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_defaults_are_public_sources_and_old_dev_paths_are_replaced() {
        let d = ModelUrls::default();
        for u in [&d.asr_gguf, &d.asr_mmproj, &d.llm_gguf_gpu, &d.llm_gguf_gpu_small, &d.llm_gguf_cpu] {
            assert!(u.starts_with("https://"), "{u}");
        }
        assert_eq!(d.server_dir, "");
        let mut old = ModelUrls {
            asr_gguf: r"E:\项目\工具\models\r2t2-gguf\r2t2-Q4_K_M.gguf".into(),
            server_dir: DEV_SERVER_DIR.into(),
            llm_gguf_cpu: "/Users/me/q.gguf".into(),
            ..ModelUrls::default()
        };
        assert!(replace_dev_defaults(&mut old));
        assert_eq!(old.asr_gguf, d.asr_gguf);
        assert_eq!(old.server_dir, "");
        assert_eq!(old.llm_gguf_cpu, "/Users/me/q.gguf", "a user's own source stays");
        assert!(!replace_dev_defaults(&mut old));
    }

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
