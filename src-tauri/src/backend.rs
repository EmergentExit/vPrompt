//! Real backend: cloud (OpenAI) and local (llama-server) clients, API key check,
//! local runtime (lazy, resident servers) and model downloads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::watch;
use vprompt_core::client::chat_stream::{LlamaChat, OpenAiChat};
use vprompt_core::client::llama_asr::LlamaAsr;
use vprompt_core::client::openai_asr::OpenAiAsr;
use vprompt_core::prompt::lang::{Lang, resolve_output_lang};

use crate::flow::{Backend, Clients, Ui};
use crate::local::download::{download_first, mirror_of};
use crate::local::hardware::{Tier, current_tier};
use crate::local::models::{LicenseAcceptance, ModelSet, ModelUrls, known_source, license_accepted, models_for};
use crate::local::runtime::{Archive, Flavor, managed_dir, this_flavor};
use crate::local::server::{LlamaServer, asr_args, llm_args, pick_free_port};
use crate::overlay::{self, DownloadProgress, UiEvent};
use crate::platform::{Credentials, ui_langid};
use crate::settings::{Mode, Settings};

pub const OPENAI_BASE: &str = "https://api.openai.com";
pub const CLOUD_ASR_MODEL: &str = "gpt-4o-transcribe";
pub const CLOUD_LLM_MODEL: &str = "gpt-6-luna";
pub const CLOUD_REASONING: &str = "none";

/// Shown in full before the R2T2 download; its SHA-256 is what gets recorded.
pub const R2T2_LICENSE_TEXT: &str = concat!(
    include_str!("../licenses/R2T2_NOTICE.txt"),
    include_str!("../licenses/R2T2_MODEL_LICENSE_zh.txt"),
    "\n\n================================================================\n\n",
    include_str!("../licenses/R2T2_MODEL_LICENSE.txt"),
);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- API key ----

/// `GET {base}/v1/models` with the key. Errors: "invalid_key", "http_<code>",
/// "network: ...". The key never appears in an error.
pub async fn validate_key(base: &str, key: &str) -> Result<(), String> {
    let client = vprompt_core::client::client_builder(base)
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("network: {}", e.without_url()))?;
    let resp = client
        .get(format!("{}/v1/models", base.trim_end_matches('/')))
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| format!("network: {}", e.without_url()).replace(key, "***"))?;
    match resp.status().as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err("invalid_key".into()),
        c => Err(format!("http_{c}")),
    }
}

// ---- local models ----

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedDownload {
    /// "asr_gguf" | "asr_mmproj" | "llm_gguf".
    pub key: &'static str,
    pub url: String,
    pub dest: PathBuf,
    pub r2t2: bool,
    /// Pin of an official source (None for a source set by the user).
    pub sha256: Option<String>,
    /// The llama-server runtime archives (key "server"); `dest` is its folder.
    pub runtime: Option<Vec<Archive>>,
}

impl PlannedDownload {
    /// Where to fetch a model from, in order: the source, then its hf-mirror.com copy.
    pub fn sources(&self) -> Vec<String> {
        let mut v = vec![self.url.clone()];
        if self.runtime.is_none()
            && let Some(m) = mirror_of(&self.url)
        {
            v.push(m);
        }
        v
    }
}

/// The files still missing under `models_dir` for `tier`, plus the llama-server
/// runtime when `server` is the managed one and absent. Refuses (with
/// "license_not_accepted") when an R2T2 file is needed and the current license
/// text has not been accepted; the runtime alone needs no license.
pub fn download_plan(
    tier: Tier,
    urls: &ModelUrls,
    models_dir: &Path,
    license: &Option<LicenseAcceptance>,
    server: &ServerLookup,
) -> Result<Vec<PlannedDownload>, String> {
    let set = models_for(tier, Some(models_dir), None);
    let all = [
        ("asr_gguf", urls.asr_gguf.clone(), set.asr_gguf, true),
        ("asr_mmproj", urls.asr_mmproj.clone(), set.asr_mmproj, true),
        ("llm_gguf", urls.llm_for(tier).to_string(), set.llm_gguf, false),
    ];
    let mut plan: Vec<PlannedDownload> = all
        .into_iter()
        .filter(|(_, _, dest, _)| !dest.is_file())
        .map(|(key, url, dest, r2t2)| {
            let sha256 = known_source(&url).map(|p| p.sha256.to_string());
            PlannedDownload { key, url, dest, r2t2, sha256, runtime: None }
        })
        .collect();
    if let Some(f) = server.flavor
        && !server.exe.is_file()
    {
        let archives = f.archives();
        plan.push(PlannedDownload {
            key: "server",
            url: archives[0].url.clone(),
            dest: server.exe.parent().map(Path::to_path_buf).unwrap_or_default(),
            r2t2: false,
            sha256: None,
            runtime: Some(archives),
        });
    }
    if plan.iter().any(|p| p.r2t2) && !license_accepted(license, R2T2_LICENSE_TEXT) {
        return Err("license_not_accepted".into());
    }
    Ok(plan)
}

/// Local path of a `file://` URL or plain path; None for http(s).
fn source_path(url: &str) -> Option<PathBuf> {
    if url.starts_with("http://") || url.starts_with("https://") || url.is_empty() {
        return None;
    }
    let p = url.strip_prefix("file:///").or_else(|| url.strip_prefix("file://")).unwrap_or(url);
    Some(PathBuf::from(p))
}

/// What local mode still lacks. Model files can be downloaded, and so can the
/// managed llama-server runtime; a llama-server folder set in Settings cannot.
#[derive(Debug, Clone, PartialEq)]
pub struct MissingFiles {
    /// Model keys ("asr_gguf", "asr_mmproj", "llm_gguf").
    pub models: Vec<String>,
    /// The llama-server executable that was looked for, when it is not there.
    pub server: Option<PathBuf>,
    /// The missing server is the managed runtime (a download fetches it).
    pub server_downloadable: bool,
}

impl MissingFiles {
    /// Missing model keys, comma separated; None when all models are there (then
    /// no license / download should be offered).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn models_list(&self) -> Option<String> {
        (!self.models.is_empty()).then(|| self.models.join(", "))
    }

    /// Files a download would fetch (models, plus the runtime when downloadable).
    pub fn download_count(&self) -> usize {
        self.models.len() + usize::from(self.server.is_some() && self.server_downloadable)
    }

    /// User-facing text: counts only, never internal keys or file names.
    pub fn message(&self, lang: Lang) -> String {
        let mut parts = Vec::new();
        let n = self.download_count();
        if n > 0 {
            let base = overlay::models_missing(lang);
            parts.push(match lang {
                Lang::Zh => format!("{base}（{n} 个）"),
                Lang::En => format!("{base} ({n})"),
            });
        }
        if let Some(exe) = self.server.as_ref().filter(|_| !self.server_downloadable) {
            parts.push(format!("{} ({})", overlay::llama_server_missing(lang), exe.display()));
        }
        parts.join("\n")
    }
}

const SERVER_EXE: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// The llama-server to run, and whether it is the managed (downloadable) runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerLookup {
    pub exe: PathBuf,
    /// Some = the managed runtime of this flavor (fetched by the model download).
    pub flavor: Option<Flavor>,
}

/// A llama-server already on this machine: the dev folder (Windows) or
/// Homebrew / `~/.local/bin` / PATH (macOS).
fn system_server() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        use crate::local::models::{find_llama_server, server_candidates};
        find_llama_server(None, &server_candidates(), std::env::var_os("PATH"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let p = Path::new(crate::local::models::DEV_SERVER_DIR).join(SERVER_EXE);
        p.is_file().then_some(p)
    }
}

/// Which llama-server this machine uses for `tier` (see `server_lookup_in`).
pub fn server_lookup(urls: &ModelUrls, tier: Tier) -> ServerLookup {
    server_lookup_in(urls, tier, vprompt_core::paths::local_data_base().as_deref(), system_server())
}

/// First hit wins: the folder set in Settings (even when its file is missing,
/// so the user sees what was looked for), a llama-server already installed
/// (`found`), the managed runtime under `local_data_base`.
pub fn server_lookup_in(
    urls: &ModelUrls,
    tier: Tier,
    local_data_base: Option<&Path>,
    found: Option<PathBuf>,
) -> ServerLookup {
    if let Some(dir) = crate::local::models::configured_server_dir(urls) {
        return ServerLookup { exe: Path::new(dir.trim()).join(SERVER_EXE), flavor: None };
    }
    if let Some(exe) = found {
        return ServerLookup { exe, flavor: None };
    }
    if let (Some(f), Some(base)) = (this_flavor(tier), local_data_base) {
        return ServerLookup { exe: managed_dir(base, f).join(SERVER_EXE), flavor: Some(f) };
    }
    let exe = if cfg!(target_os = "macos") {
        PathBuf::from("/opt/homebrew/bin/llama-server")
    } else {
        Path::new(crate::local::models::DEV_SERVER_DIR).join(SERVER_EXE)
    };
    ServerLookup { exe, flavor: None }
}

/// Files to run with: the downloaded copy under `models_dir`, else the source
/// itself when it is a local file (dev setup). Err lists what is missing.
pub fn resolve_model_set(tier: Tier, urls: &ModelUrls, models_dir: &Path) -> Result<ModelSet, MissingFiles> {
    let lookup = server_lookup(urls, tier);
    let server_dir = lookup.exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let dl = models_for(tier, Some(models_dir), Some(&server_dir));
    let mut missing = Vec::new();
    let mut pick = |key: &str, downloaded: PathBuf, url: &str| -> PathBuf {
        if downloaded.is_file() {
            return downloaded;
        }
        match source_path(url).filter(|p| p.is_file()) {
            Some(p) => p,
            None => {
                missing.push(key.to_string());
                downloaded
            }
        }
    };
    let set = ModelSet {
        asr_gguf: pick("asr_gguf", dl.asr_gguf.clone(), &urls.asr_gguf),
        asr_mmproj: pick("asr_mmproj", dl.asr_mmproj.clone(), &urls.asr_mmproj),
        llm_gguf: pick("llm_gguf", dl.llm_gguf.clone(), urls.llm_for(tier)),
        server_dir: dl.server_dir.clone(),
    };
    let server = Some(set.server_exe()).filter(|exe| !exe.is_file());
    if missing.is_empty() && server.is_none() {
        Ok(set)
    } else {
        Err(MissingFiles { models: missing, server, server_downloadable: lookup.flavor.is_some() })
    }
}

/// Free space shown before a download: ASR + mmproj + the largest cleanup LLM
/// (~6.3 GiB on disk) + the CUDA runtime (~0.6 GiB), plus headroom for `.part` files.
pub const MODELS_REQUIRED_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Approximate download size of each local setup (bytes), summed from the
/// configured model sources. 0 when a source is a URL (size not known yet).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TierSizes {
    pub gpu: u64,
    pub gpu_small: u64,
    pub cpu: u64,
}

/// Bytes of a `file://`/plain-path source; 0 for http(s) or a missing file.
fn source_len(url: &str) -> u64 {
    source_path(url).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
}

/// Measured sizes of the three setups, used when the sources are URLs (their
/// size is unknown locally). Bytes: ~6.3 / ~4.5 / ~2.8 GiB.
pub const TIER_ESTIMATE_BYTES: [u64; 3] = [6_727_000_000, 4_856_000_000, 3_030_000_000];

/// Download size per setup, from the model file list; falls back to the
/// per-tier estimate when the sources are URLs (the line always shows).
pub fn tier_sizes(urls: &ModelUrls) -> TierSizes {
    let shared = source_len(&urls.asr_gguf) + source_len(&urls.asr_mmproj);
    let pick = |llm: u64, estimate: u64| {
        let n = shared + llm;
        if n == 0 { estimate } else { n }
    };
    TierSizes {
        gpu: pick(source_len(&urls.llm_gguf_gpu), TIER_ESTIMATE_BYTES[0]),
        gpu_small: pick(source_len(&urls.llm_gguf_gpu_small), TIER_ESTIMATE_BYTES[1]),
        cpu: pick(source_len(&urls.llm_gguf_cpu), TIER_ESTIMATE_BYTES[2]),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsDirSource {
    /// The user chose a folder in Settings.
    Configured,
    /// `%LOCALAPPDATA%\vPrompt\models` (macOS: Application Support).
    Default,
    /// The dev model folder, used when the default folder is absent.
    Dev,
}

impl ModelsDirSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelsDirSource::Configured => "configured",
            ModelsDirSource::Default => "default",
            ModelsDirSource::Dev => "dev",
        }
    }
}

/// `<local_app_data>\vPrompt\models` (or the temp dir when it is unset).
pub fn default_models_dir_in(local_app_data: Option<&Path>) -> PathBuf {
    local_app_data
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
        .join("vPrompt")
        .join("models")
}

/// The dev model folder (`E:\项目\工具\models` in this project's setup).
pub fn dev_models_dir() -> PathBuf {
    PathBuf::from(crate::local::models::DEV_MODELS_DIR)
}

/// Whether the validated dev model files are present on this machine.
pub fn dev_models_present() -> bool {
    Path::new(crate::local::models::DEV_ASR).is_file()
}

/// Where downloaded models go, and why. A chosen folder always wins; without
/// one, `%LOCALAPPDATA%\vPrompt\models` is used, falling back to the dev folder
/// only when that default folder does not exist yet and the dev files do.
pub fn resolve_models_dir(
    configured: Option<&str>,
    local_app_data: Option<&Path>,
    dev_present: bool,
) -> (PathBuf, ModelsDirSource) {
    if let Some(dir) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return (PathBuf::from(dir), ModelsDirSource::Configured);
    }
    let default = default_models_dir_in(local_app_data);
    if !default.is_dir() && dev_present {
        (dev_models_dir(), ModelsDirSource::Dev)
    } else {
        (default, ModelsDirSource::Default)
    }
}

/// A changed folder needs an explicit choice when the old one holds models and
/// the new one does not (nothing is moved: keeping or re-downloading is asked).
pub fn models_dir_change_needs_choice(old_dir: &Path, new_dir: &Path) -> bool {
    old_dir != new_dir && models_present(old_dir) && !models_present(new_dir)
}

/// Any `.gguf` file directly in `dir` (i.e. models were downloaded there).
pub fn models_present(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf"))
        })
    })
}

/// Runs the planned downloads in order, emitting `download` progress (throttled).
pub async fn run_downloads(plan: Vec<PlannedDownload>, ui: Arc<dyn Ui>) -> Result<(), String> {
    for p in plan {
        let last = Mutex::new(Instant::now() - Duration::from_secs(1));
        let ui2 = ui.clone();
        let key = p.key;
        let progress = move |done: u64, total: u64| {
            let mut l = lock(&last);
            if l.elapsed() >= Duration::from_millis(200) || (total > 0 && done >= total) {
                *l = Instant::now();
                ui2.emit(UiEvent::Download(DownloadProgress {
                    state: "progress",
                    file: key.into(),
                    done,
                    total,
                    message: String::new(),
                }));
            }
        };
        let r = match &p.runtime {
            Some(archives) => crate::local::runtime::install(archives, &p.dest, progress).await,
            None => download_first(&p.sources(), &p.dest, p.sha256.as_deref(), progress).await,
        };
        if let Err(e) = r {
            // URLs and source paths can name model files: keep them in the log,
            // show only a functional code in the UI.
            crate::logging::warn(&format!("download {key} failed: {e}"));
            return Err("download_failed".into());
        }
    }
    Ok(())
}

// ---- local runtime ----

#[derive(Debug, Clone, PartialEq)]
pub struct LocalUrls {
    pub asr: String,
    pub llm: String,
}

struct Servers {
    asr: LlamaServer,
    llm: LlamaServer,
}

impl Servers {
    fn urls(&self) -> LocalUrls {
        LocalUrls { asr: self.asr.base_url(), llm: self.llm.base_url() }
    }

    /// None while both servers are up; otherwise which one died and why.
    fn dead_reason(&mut self) -> Option<String> {
        if let Some(why) = self.asr.dead_reason() {
            return Some(format!("asr server: {why}"));
        }
        self.llm.dead_reason().map(|why| format!("llm server: {why}"))
    }
}

type StartRx = watch::Receiver<Option<Result<LocalUrls, String>>>;

#[derive(Default)]
struct LocalInner {
    servers: Option<Servers>,
    starting: Option<StartRx>,
    /// Bumped by `stop`: a start that finishes after it is discarded.
    epoch: u64,
}

/// Two llama-servers (ASR, LLM), started lazily and kept until `stop` (mode
/// switch or quit). Dropping them kills the processes.
pub struct LocalRuntime {
    inner: Arc<Mutex<LocalInner>>,
    /// Detected best setup (nvidia-smi, cached).
    tier: Arc<OnceLock<Tier>>,
    /// Setup chosen in Settings (`auto` is resolved before it gets here).
    preferred_tier: Mutex<Option<Tier>>,
    /// Changeable from Settings; servers are stopped when it changes.
    models_dir: Mutex<PathBuf>,
    starter: Arc<Starter>,
}

/// Starts both servers (replaced by fakes in tests).
type Starter = dyn Fn(Tier, &ModelUrls, &Path, Lang) -> Result<Servers, String> + Send + Sync;

fn two_ports() -> Result<(u16, u16), String> {
    for _ in 0..5 {
        let a = pick_free_port().map_err(|e| e.to_string())?;
        let b = pick_free_port().map_err(|e| e.to_string())?;
        if a != b {
            return Ok((a, b));
        }
    }
    Err("no free ports".into())
}

/// True when the two servers load one after the other. On a CPU-only Mac (Intel or a
/// VM without Metal) loading both at once made the LLM load 20x slower than alone
/// (43 s vs 2 s from a shell, over the 120 s start timeout inside the app); GPU tiers
/// and Windows keep loading in parallel.
fn sequential_start(tier: Tier) -> bool {
    cfg!(target_os = "macos") && tier == Tier::Cpu
}

/// Warm-up requests before the servers are reported ready (see
/// `vprompt_core::pipeline::warm_up` and `reply::run::warm_up_analysis`), so the
/// first utterance and the first reply analysis are as fast as the next.
fn warm_servers(s: &Servers, lang: Lang) {
    let u = s.urls();
    // 1 s of silence: enough to run the audio encoder once.
    let wav = crate::audio_proc::encode_wav(&[0.0; 16_000], crate::audio_proc::TARGET_RATE);
    let t = Instant::now();
    match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt.block_on(async {
            let llm = LlamaChat::new(u.llm);
            // The reply prompt first: the dictation prompt then holds the slot,
            // and the reply prompt waits in the server's prompt cache.
            vprompt_core::reply::run::warm_up_analysis(lang, &llm).await;
            vprompt_core::pipeline::warm_up(&LlamaAsr::new(u.asr), &llm, &wav, lang).await
        }),
        Err(e) => {
            crate::logging::warn(&format!("local warm-up skipped: {e}"));
            return;
        }
    }
    crate::logging::info(&format!("local servers warmed in {:.1}s", t.elapsed().as_secs_f32()));
}

/// Load-time memory goes back to the system first; the warm-up then pulls in
/// only what inference touches, so the first utterance is still fast.
fn settle(s: &Servers, lang: Lang) {
    s.asr.trim_memory();
    s.llm.trim_memory();
    warm_servers(s, lang);
}

fn start_servers(tier: Tier, urls: &ModelUrls, models_dir: &Path, lang: Lang) -> Result<Servers, String> {
    let set = resolve_model_set(tier, urls, models_dir).map_err(|m| m.message(lang))?;
    let exe = set.server_exe();
    let (pa, pl) = two_ports()?;
    if sequential_start(tier) {
        let asr = LlamaServer::start(&exe, &asr_args(&set, tier, pa), pa, tier, "asr")
            .map_err(|e| format!("asr server: {e}"))?;
        let llm = LlamaServer::start(&exe, &llm_args(&set, tier, pl), pl, tier, "llm")
            .map_err(|e| format!("llm server: {e}"))?;
        let servers = Servers { asr, llm };
        settle(&servers, lang);
        return Ok(servers);
    }
    let (asr, llm) = std::thread::scope(|s| {
        let a = s.spawn(|| LlamaServer::start(&exe, &asr_args(&set, tier, pa), pa, tier, "asr"));
        let l = s.spawn(|| LlamaServer::start(&exe, &llm_args(&set, tier, pl), pl, tier, "llm"));
        (
            a.join().unwrap_or_else(|_| Err("asr server thread panicked".into())),
            l.join().unwrap_or_else(|_| Err("llm server thread panicked".into())),
        )
    });
    let servers =
        Servers { asr: asr.map_err(|e| format!("asr server: {e}"))?, llm: llm.map_err(|e| format!("llm server: {e}"))? };
    settle(&servers, lang);
    Ok(servers)
}

impl LocalRuntime {
    pub fn new(models_dir: PathBuf) -> Self {
        Self {
            inner: Arc::default(),
            tier: Arc::default(),
            preferred_tier: Mutex::new(None),
            models_dir: Mutex::new(models_dir),
            starter: Arc::new(start_servers),
        }
    }

    #[cfg(test)]
    fn with_starter(tier: Tier, starter: Arc<Starter>) -> Self {
        let rt = Self {
            inner: Arc::default(),
            tier: Arc::default(),
            preferred_tier: Mutex::new(None),
            models_dir: Mutex::new(PathBuf::new()),
            starter,
        };
        let _ = rt.tier.set(tier);
        rt
    }

    /// Simulates an ASR server crash (tests only).
    #[cfg(test)]
    fn kill_asr_for_test(&self) {
        if let Some(s) = lock(&self.inner).servers.as_mut() {
            s.asr.kill_for_test();
        }
    }

    /// Simulates an LLM server crash (tests only).
    #[cfg(test)]
    pub(crate) fn kill_llm_for_test(&self) {
        if let Some(s) = lock(&self.inner).servers.as_mut() {
            s.llm.kill_for_test();
        }
    }

    /// Hardware tier (the chosen setup, else nvidia-smi's best). Blocks up to
    /// 5 s on first call.
    pub fn tier(&self) -> Tier {
        if let Some(t) = *lock(&self.preferred_tier) {
            return t;
        }
        *self.tier.get_or_init(current_tier)
    }

    /// Uses a setup chosen in Settings/machine detection; running servers are
    /// stopped when it changes.
    pub fn set_tier(&self, tier: Tier) {
        let mut g = lock(&self.preferred_tier);
        if *g == Some(tier) {
            return;
        }
        let old = g.replace(tier);
        drop(g);
        if old.is_some() {
            self.stop();
        }
    }

    pub fn models_dir(&self) -> PathBuf {
        lock(&self.models_dir).clone()
    }

    /// Points the runtime at another models folder. Running servers keep the
    /// old files open, so they are stopped; the next use starts from `dir`.
    pub fn set_models_dir(&self, dir: PathBuf) {
        let mut g = lock(&self.models_dir);
        if *g == dir {
            return;
        }
        *g = dir;
        drop(g);
        self.stop();
    }

    /// True while both servers are up (a crashed one is noticed here, and restarted
    /// by the next `begin`).
    pub fn running(&self) -> bool {
        lock(&self.inner).servers.as_mut().is_some_and(|s| s.dead_reason().is_none())
    }

    pub fn starting(&self) -> bool {
        lock(&self.inner).starting.is_some()
    }

    /// Stops (kills) the servers; an in-flight start is discarded when it ends.
    pub fn stop(&self) {
        let old = {
            let mut g = lock(&self.inner);
            g.epoch += 1;
            g.starting = None;
            g.servers.take()
        };
        drop(old);
    }

    /// Starts the servers in the background unless running or starting.
    /// The start survives the caller being cancelled.
    pub fn begin(&self, urls: ModelUrls, ui: Arc<dyn Ui>, lang: Lang) -> StartRx {
        let mut g = lock(&self.inner);
        let mut died = None;
        if let Some(s) = g.servers.as_mut() {
            match s.dead_reason() {
                None => return watch::channel(Some(Ok(s.urls()))).1,
                // A server crashed since the last utterance: drop the pair and start again.
                Some(why) => died = Some((why, g.servers.take())),
            }
        }
        if let Some(rx) = &g.starting {
            return rx.clone();
        }
        let (tx, rx) = watch::channel(None);
        g.starting = Some(rx.clone());
        let epoch = g.epoch;
        drop(g);
        if let Some((why, dead)) = died {
            drop(dead); // kills the survivor
            crate::logging::warn(&format!("local server died: {why}"));
            let message = format!("{}: {why}", overlay::local_died(lang));
            ui.emit(UiEvent::Status { key: "local_failed".into(), message });
        }
        ui.emit(UiEvent::Status { key: "local_starting".into(), message: overlay::local_starting(lang).into() });
        let inner = self.inner.clone();
        let preferred = *lock(&self.preferred_tier);
        let cached = self.tier.get().copied();
        let models_dir = self.models_dir();
        let starter = self.starter.clone();
        std::thread::Builder::new()
            .name("vprompt-local-start".into())
            .spawn(move || {
                let tier = preferred
                    .or(cached)
                    .unwrap_or_else(current_tier);
                let t = Instant::now();
                let started = starter(tier, &urls, &models_dir, lang);
                let mut g = lock(&inner);
                let current = g.epoch == epoch;
                let out = match started {
                    Ok(s) if current => {
                        let u = s.urls();
                        g.servers = Some(s);
                        Ok(u)
                    }
                    Ok(_) => Err("local models were stopped".to_string()),
                    Err(e) => Err(e),
                };
                if current {
                    g.starting = None;
                }
                drop(g);
                match &out {
                    Ok(_) => {
                        crate::logging::info(&format!(
                            "local servers ready in {:.1}s ({tier:?})",
                            t.elapsed().as_secs_f32()
                        ));
                        ui.emit(UiEvent::Status { key: "local_ready".into(), message: String::new() });
                    }
                    Err(e) => {
                        crate::logging::warn(&format!("local servers failed: {e}"));
                        ui.emit(UiEvent::Status { key: "local_failed".into(), message: e.clone() });
                    }
                }
                let _ = tx.send(Some(out));
            })
            .expect("spawn local start thread");
        rx
    }

    /// Server URLs, starting the servers first if needed (up to ~120 s).
    pub async fn ensure(&self, urls: ModelUrls, ui: Arc<dyn Ui>, lang: Lang) -> Result<LocalUrls, String> {
        let mut rx = self.begin(urls, ui, lang);
        let v = rx.wait_for(|v| v.is_some()).await.map_err(|_| "local start aborted".to_string())?;
        v.clone().unwrap_or_else(|| Err("local start aborted".into()))
    }
}

// ---- backend ----

pub struct AppBackend {
    pub settings: Arc<RwLock<Settings>>,
    pub creds: Arc<dyn Credentials + Send + Sync>,
    pub local: Arc<LocalRuntime>,
    pub openai_base: String,
}

impl AppBackend {
    fn snapshot(&self) -> (Mode, ModelUrls) {
        let s = self.settings.read().unwrap_or_else(|e| e.into_inner());
        (s.mode, s.model_urls.clone())
    }
}

#[async_trait]
impl Backend for AppBackend {
    fn lang(&self) -> Lang {
        let s = self.settings.read().unwrap_or_else(|e| e.into_inner());
        resolve_output_lang(&s.output_lang, ui_langid())
    }

    fn custom_templates(&self) -> Vec<crate::settings::CustomTemplate> {
        self.settings.read().unwrap_or_else(|e| e.into_inner()).templates.clone()
    }
    fn reply_hotkey(&self) -> String {
        self.settings.read().unwrap_or_else(|e| e.into_inner()).reply_hotkey.clone()
    }

    async fn clients(&self, ui: Arc<dyn Ui>) -> Result<Clients, String> {
        let (mode, urls) = self.snapshot();
        let lang = self.lang();
        match mode {
            Mode::Cloud => {
                let creds = self.creds.clone();
                let key = tokio::task::spawn_blocking(move || creds.get())
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                let Some(key) = key.filter(|k| !k.trim().is_empty()) else {
                    return Err(overlay::no_api_key(lang).into());
                };
                Ok(Clients {
                    asr: Arc::new(OpenAiAsr::new(&self.openai_base, key.clone(), CLOUD_ASR_MODEL)),
                    llm: Arc::new(OpenAiChat::new(&self.openai_base, key, CLOUD_LLM_MODEL, CLOUD_REASONING)),
                    cloud: true,
                    local_turn_chars: vprompt_core::context::vocab::TURN_CHARS,
                    tier: "cloud",
                })
            }
            Mode::Local => {
                let u = self.local.ensure(urls, ui, lang).await?;
                let tier = self.local.tier();
                let local_turn_chars = crate::local::hardware::context_turn_chars(tier);
                Ok(Clients {
                    asr: Arc::new(LlamaAsr::new(u.asr)),
                    llm: Arc::new(LlamaChat::new(u.llm)),
                    cloud: false,
                    local_turn_chars,
                    tier: match tier {
                        Tier::Gpu => "gpu",
                        Tier::GpuSmall => "gpu_small",
                        Tier::Cpu => "cpu",
                    },
                })
            }
        }
    }

    fn warm_up(&self, ui: Arc<dyn Ui>) {
        let (mode, urls) = self.snapshot();
        if mode == Mode::Local {
            let _ = self.local.begin(urls, ui, self.lang());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::hardware::Tier;
    use crate::local::models::{ModelUrls, record_acceptance};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn statuses(ui: &crate::flow::tests::FakeUi) -> Vec<(String, String)> {
        ui.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                UiEvent::Status { key, message } => Some((key.clone(), message.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn only_the_mac_cpu_tier_starts_servers_one_by_one() {
        assert_eq!(sequential_start(Tier::Cpu), cfg!(target_os = "macos"));
        assert!(!sequential_start(Tier::Gpu));
        assert!(!sequential_start(Tier::GpuSmall));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dead_server_is_restarted_on_next_use() {
        let starts = Arc::new(AtomicUsize::new(0));
        let n = starts.clone();
        let rt = LocalRuntime::with_starter(
            Tier::Cpu,
            Arc::new(move |_, _, _, _| {
                n.fetch_add(1, Ordering::SeqCst);
                use crate::local::server::tests::start_fake;
                Ok(Servers { asr: start_fake()?, llm: start_fake()? })
            }),
        );
        let ui = Arc::new(crate::flow::tests::FakeUi::default());
        let first = rt.ensure(ModelUrls::dev(), ui.clone(), Lang::En).await.unwrap();
        assert!(rt.running());
        // Same servers while they live.
        assert_eq!(rt.ensure(ModelUrls::dev(), ui.clone(), Lang::En).await.unwrap(), first);
        assert_eq!(starts.load(Ordering::SeqCst), 1);

        rt.kill_asr_for_test();
        assert!(!rt.running(), "a dead server must not look ready");
        let second = rt.ensure(ModelUrls::dev(), ui.clone(), Lang::En).await.unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 2);
        assert_ne!(second.asr, first.asr);
        assert!(rt.running());
        let keys: Vec<String> = statuses(&ui).into_iter().map(|s| s.0).collect();
        assert_eq!(keys, ["local_starting", "local_ready", "local_failed", "local_starting", "local_ready"]);
        let (_, why) = statuses(&ui).into_iter().find(|s| s.0 == "local_failed").unwrap();
        assert!(why.contains("stopped unexpectedly") && why.contains("exited"), "{why}");
        rt.stop();
        assert!(!rt.running());
    }

    fn urls(dir: &std::path::Path) -> ModelUrls {
        ModelUrls {
            asr_gguf: dir.join("src-asr.gguf").to_string_lossy().into(),
            asr_mmproj: dir.join("src-mm.gguf").to_string_lossy().into(),
            llm_gguf_gpu: dir.join("src-gemma.gguf").to_string_lossy().into(),
            llm_gguf_gpu_small: dir.join("src-gemma-e2b.gguf").to_string_lossy().into(),
            llm_gguf_cpu: dir.join("src-qwen.gguf").to_string_lossy().into(),
            server_dir: dir.join("bin").to_string_lossy().into(),
        }
    }

    #[test]
    fn download_requires_r2t2_license() {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        let u = urls(d.path());
        let mut lic = None;
        let e = download_plan(Tier::Gpu, &u, &models, &lic, &set_server()).unwrap_err();
        assert_eq!(e, "license_not_accepted");
        record_acceptance(&mut lic, "an old license text", 1);
        assert_eq!(download_plan(Tier::Gpu, &u, &models, &lic, &set_server()).unwrap_err(), "license_not_accepted");
        record_acceptance(&mut lic, R2T2_LICENSE_TEXT, 1);
        let plan = download_plan(Tier::Gpu, &u, &models, &lic, &set_server()).unwrap();
        let keys: Vec<&str> = plan.iter().map(|p| p.key).collect();
        assert_eq!(keys, vec!["asr_gguf", "asr_mmproj", "llm_gguf"]);
        // GPU tier fetches Gemma, CPU tier Qwen.
        assert!(plan[2].url.contains("gemma"));
        assert!(plan[2].dest.to_string_lossy().contains("gemma-4-E4B"));
        let cpu = download_plan(Tier::Cpu, &u, &models, &lic, &set_server()).unwrap();
        assert!(cpu[2].url.contains("qwen"));
        assert!(cpu[2].dest.to_string_lossy().contains("Qwen3.5-2B"));
    }

    #[test]
    fn download_plan_skips_present_files_and_needs_no_license_without_r2t2() {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("r2t2-Q4_K_M.gguf"), b"x").unwrap();
        std::fs::write(models.join("mmproj-r2t2-f16.gguf"), b"x").unwrap();
        let plan = download_plan(Tier::Cpu, &urls(d.path()), &models, &None, &set_server()).unwrap();
        let keys: Vec<&str> = plan.iter().map(|p| p.key).collect();
        assert_eq!(keys, vec!["llm_gguf"]);
    }

    #[test]
    fn model_set_prefers_downloads_then_local_sources() {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        let u = urls(d.path());
        assert!(resolve_model_set(Tier::Gpu, &u, &models).is_err());
        for f in ["src-asr.gguf", "src-mm.gguf", "src-gemma.gguf"] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        std::fs::create_dir_all(d.path().join("bin")).unwrap();
        std::fs::write(d.path().join("bin").join(format!("llama-server{}", std::env::consts::EXE_SUFFIX)), b"x").unwrap();
        let set = resolve_model_set(Tier::Gpu, &u, &models).unwrap();
        assert!(set.llm_gguf.ends_with("src-gemma.gguf"));
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("gemma-4-E4B-it-Q4_K_M.gguf"), b"x").unwrap();
        let set = resolve_model_set(Tier::Gpu, &u, &models).unwrap();
        assert_eq!(set.llm_gguf, models.join("gemma-4-E4B-it-Q4_K_M.gguf"));
        // CPU tier needs Qwen, which is missing.
        let e = resolve_model_set(Tier::Cpu, &u, &models).unwrap_err();
        assert_eq!(e.models, vec!["llm_gguf"], "{e:?}");
    }

    #[test]
    fn missing_llama_server_is_reported_apart_from_models() {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        let u = urls(d.path());
        for f in ["src-asr.gguf", "src-mm.gguf", "src-gemma.gguf"] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        // All models are there, only llama-server is missing.
        let e = resolve_model_set(Tier::Gpu, &u, &models).unwrap_err();
        assert!(e.models.is_empty(), "{e:?}");
        assert_eq!(e.server, Some(d.path().join("bin").join(format!("llama-server{}", std::env::consts::EXE_SUFFIX))));
        // Nothing to download, so no license / download offer.
        assert_eq!(e.models_list(), None);
        let en = e.message(Lang::En);
        #[cfg(not(target_os = "macos"))]
        {
            assert!(en.starts_with("llama-server not found"), "{en}");
            assert!(en.contains("Settings") && en.contains("Advanced"), "{en}");
            let zh = e.message(Lang::Zh);
            assert!(zh.contains("llama-server") && zh.contains("设置"), "{zh}");
        }
        // macOS: the Homebrew hint instead.
        #[cfg(target_os = "macos")]
        {
            assert!(en.starts_with("Local mode needs llama.cpp: run brew install llama.cpp"), "{en}");
            let zh = e.message(Lang::Zh);
            assert!(zh.contains("brew install llama.cpp") && zh.contains("终端"), "{zh}");
        }
        assert!(!en.contains("model files"), "{en}");
        // Starting reports the same message.
        let err = start_servers(Tier::Gpu, &u, &models, Lang::En).err().unwrap();
        assert_eq!(err, en);

        // Models missing too: both are mentioned, but only as counts.
        std::fs::remove_file(d.path().join("src-gemma.gguf")).unwrap();
        let e = resolve_model_set(Tier::Gpu, &u, &models).unwrap_err();
        assert_eq!(e.models_list().as_deref(), Some("llm_gguf"));
        let en = e.message(Lang::En);
        assert!(en.contains("(1)") && en.contains(overlay::llama_server_missing(Lang::En)), "{en}");
        assert!(!en.contains("llm_gguf") && !en.contains("gguf"), "{en}");
    }

    #[test]
    fn cloud_defaults() {
        assert_eq!(CLOUD_ASR_MODEL, "gpt-4o-transcribe");
        assert_eq!(CLOUD_LLM_MODEL, "gpt-6-luna");
        assert_eq!(CLOUD_REASONING, "none");
    }

    #[test]
    fn models_dir_resolves_default_choice_and_dev_fallback() {
        let lad = Path::new(r"C:\Users\u\AppData\Local");
        let d = tempfile::tempdir().unwrap();
        // Unset + missing default + no dev files: the per-user default.
        let (p, src) = resolve_models_dir(None, Some(lad), false);
        assert_eq!(p, lad.join("vPrompt").join("models"));
        assert_eq!(src, ModelsDirSource::Default);
        // Unset + missing default + dev files present: the dev folder.
        let (p, src) = resolve_models_dir(None, Some(lad), true);
        assert_eq!(p, dev_models_dir());
        assert_eq!(src, ModelsDirSource::Dev);
        // An existing default folder wins over the dev fallback.
        let default_dir = d.path().join("vPrompt").join("models");
        std::fs::create_dir_all(&default_dir).unwrap();
        let (p, src) = resolve_models_dir(None, Some(&d.path().join("")), true);
        assert_eq!(p, d.path().join("vPrompt").join("models"));
        assert_eq!(src, ModelsDirSource::Default);
        // A chosen folder always wins.
        let chosen = d.path().join("elsewhere");
        let (p, src) = resolve_models_dir(Some(chosen.to_str().unwrap()), Some(lad), true);
        assert_eq!(p, chosen);
        assert_eq!(src, ModelsDirSource::Configured);
        let (p, _) = resolve_models_dir(Some("  "), Some(lad), false);
        assert_eq!(p, lad.join("vPrompt").join("models"));
    }

    #[test]
    fn models_present_finds_gguf_files_only() {
        let d = tempfile::tempdir().unwrap();
        assert!(!models_present(d.path()));
        std::fs::write(d.path().join("notes.txt"), b"x").unwrap();
        assert!(!models_present(d.path()));
        std::fs::write(d.path().join("gemma.gguf"), b"x").unwrap();
        assert!(models_present(d.path()));
    }

    #[test]
    fn changing_a_folder_with_models_asks_first() {
        let d = tempfile::tempdir().unwrap();
        let old = d.path().join("old");
        let new = d.path().join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        // Nothing downloaded yet: no choice.
        assert!(!models_dir_change_needs_choice(&old, &new));
        assert!(!models_dir_change_needs_choice(&old, &old));
        std::fs::write(old.join("gemma.gguf"), b"x").unwrap();
        // Old folder has models, new one does not.
        assert!(models_dir_change_needs_choice(&old, &new));
        // New folder already has them: nothing to ask.
        std::fs::write(new.join("gemma.gguf"), b"x").unwrap();
        assert!(!models_dir_change_needs_choice(&old, &new));
    }

    #[test]
    fn custom_models_dir_is_used_by_the_download_plan() {
        let d = tempfile::tempdir().unwrap();
        let custom = d.path().join("D-drive").join("vprompt-models");
        let u = urls(d.path());
        let mut lic = None;
        record_acceptance(&mut lic, R2T2_LICENSE_TEXT, 1);
        let plan = download_plan(Tier::Cpu, &u, &custom, &lic, &set_server()).unwrap();
        assert!(!plan.is_empty());
        for p in &plan {
            assert!(p.dest.starts_with(&custom), "{:?} not under {custom:?}", p.dest);
        }
        assert!(plan[0].dest.ends_with("r2t2-Q4_K_M.gguf"));
    }

    #[test]
    fn required_free_space_is_stated() {
        // Largest tier (~6.3 GiB) + the CUDA runtime (~0.6 GiB) + a `.part` file.
        assert_eq!(MODELS_REQUIRED_BYTES, 8 * 1024 * 1024 * 1024);
    }

    const EXE: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

    /// A llama-server folder set in Settings (never downloaded).
    fn set_server() -> ServerLookup {
        ServerLookup { exe: Path::new("configured").join(EXE), flavor: None }
    }

    #[test]
    fn server_lookup_order_is_setting_then_system_then_managed() {
        let base = Path::new("/data");
        let mut u = ModelUrls::default();
        let found = PathBuf::from("/opt/homebrew/bin/llama-server");
        // Nothing set or installed: the managed runtime for this machine (downloadable).
        let flavor = crate::local::runtime::this_flavor(Tier::Cpu);
        let m = server_lookup_in(&u, Tier::Cpu, Some(base), None);
        if let Some(f) = flavor {
            assert_eq!(m.flavor, Some(f));
            assert_eq!(m.exe, crate::local::runtime::managed_dir(base, f).join(EXE));
        }
        // A system llama-server (dev folder / Homebrew) wins over the managed one.
        let s = server_lookup_in(&u, Tier::Cpu, Some(base), Some(found.clone()));
        assert_eq!((s.exe, s.flavor), (found.clone(), None));
        // A folder set in Settings wins over both, even when its file is missing.
        u.server_dir = "/my/llama".into();
        let c = server_lookup_in(&u, Tier::Cpu, Some(base), Some(found));
        assert_eq!((c.exe, c.flavor), (Path::new("/my/llama").join(EXE), None));
        // The old dev default in Settings counts as not set.
        u.server_dir = crate::local::models::DEV_SERVER_DIR.into();
        assert_eq!(server_lookup_in(&u, Tier::Cpu, Some(base), None).flavor, flavor);
    }

    fn managed(d: &Path) -> ServerLookup {
        let f = crate::local::runtime::Flavor::WinCpu;
        ServerLookup { exe: d.join("rt").join(EXE), flavor: Some(f) }
    }

    #[test]
    fn a_missing_managed_runtime_is_downloaded_without_the_license() {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        for f in ["r2t2-Q4_K_M.gguf", "mmproj-r2t2-f16.gguf", "Qwen3.5-2B-Q4_K_M.gguf"] {
            std::fs::write(models.join(f), b"x").unwrap();
        }
        let srv = managed(d.path());
        let plan = download_plan(Tier::Cpu, &urls(d.path()), &models, &None, &srv).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].key, "server");
        assert_eq!(plan[0].dest, d.path().join("rt"));
        assert_eq!(plan[0].runtime, Some(crate::local::runtime::Flavor::WinCpu.archives()));
        // Present: nothing to fetch. Not managed (a setting): never downloaded.
        std::fs::create_dir_all(d.path().join("rt")).unwrap();
        std::fs::write(&srv.exe, b"x").unwrap();
        assert!(download_plan(Tier::Cpu, &urls(d.path()), &models, &None, &srv).unwrap().is_empty());
        let set = ServerLookup { exe: d.path().join("nope").join(EXE), flavor: None };
        assert!(download_plan(Tier::Cpu, &urls(d.path()), &models, &None, &set).unwrap().is_empty());
    }

    #[test]
    fn official_sources_are_pinned_and_mirrored_in_the_plan() {
        let d = tempfile::tempdir().unwrap();
        let mut lic = None;
        record_acceptance(&mut lic, R2T2_LICENSE_TEXT, 1);
        let srv = ServerLookup { exe: d.path().join(EXE), flavor: None };
        let plan = download_plan(Tier::Cpu, &ModelUrls::default(), &d.path().join("m"), &lic, &srv).unwrap();
        assert_eq!(plan.len(), 3);
        for p in &plan {
            let pin = crate::local::models::known_source(&p.url).unwrap();
            assert_eq!(p.sha256.as_deref(), Some(pin.sha256));
            assert_eq!(p.sources(), vec![p.url.clone(), crate::local::download::mirror_of(&p.url).unwrap()]);
        }
        // A user-set source: no pin, no mirror.
        let own = download_plan(Tier::Cpu, &urls(d.path()), &d.path().join("m"), &lic, &srv).unwrap();
        assert!(own.iter().all(|p| p.sha256.is_none() && p.sources() == vec![p.url.clone()]));
    }

    #[test]
    fn a_downloadable_runtime_is_counted_not_reported_as_not_found() {
        let m = MissingFiles {
            models: vec!["llm_gguf".into()],
            server: Some(PathBuf::from("/data/rt").join(EXE)),
            server_downloadable: true,
        };
        assert_eq!(m.download_count(), 2);
        let en = m.message(Lang::En);
        assert!(en.contains("(2)"), "{en}");
        assert!(!en.contains(overlay::llama_server_missing(Lang::En)), "{en}");
        let set = MissingFiles { server_downloadable: false, ..m };
        assert_eq!(set.download_count(), 1);
        assert!(set.message(Lang::En).contains(overlay::llama_server_missing(Lang::En)));
    }

    #[test]
    fn tier_sizes_sum_the_model_files() {
        let d = tempfile::tempdir().unwrap();
        let u = urls(d.path());
        let write = |name: &str, n: u64| std::fs::write(d.path().join(name), vec![0u8; n as usize]).unwrap();
        write("src-asr.gguf", 10);
        write("src-mm.gguf", 5);
        write("src-gemma.gguf", 100);
        write("src-gemma-e2b.gguf", 60);
        write("src-qwen.gguf", 20);
        assert_eq!(
            tier_sizes(&u),
            TierSizes { gpu: 115, gpu_small: 75, cpu: 35 }
        );
        // Unknown sources (URLs) fall back to the per-tier estimates.
        let d2 = tempfile::tempdir().unwrap();
        let e = tier_sizes(&urls(d2.path()));
        assert_eq!([e.gpu, e.gpu_small, e.cpu], TIER_ESTIMATE_BYTES, "sizes must always show");
    }

    #[test]
    fn missing_files_message_names_no_models_or_paths() {
        let e = MissingFiles {
            models: vec!["asr_gguf".into(), "llm_gguf".into()],
            server: Some(PathBuf::from(r"E:\tools\llama-server.exe")),
            server_downloadable: false,
        };
        for lang in [Lang::En, Lang::Zh] {
            let m = e.message(lang);
            for banned in ["gguf", "asr_", "llm_", "Gemma", "Qwen", "R2T2", "r2t2"] {
                assert!(!m.contains(banned), "{banned} leaked in {m}");
            }
            // The server is a tool path, not a model file; it may be shown.
            assert!(m.contains("llama-server"), "{m}");
        }
        let en = e.message(Lang::En);
        assert!(en.contains("(2)"), "{en}");
    }

    #[tokio::test]
    async fn download_failures_do_not_expose_model_file_names() {
        let d = tempfile::tempdir().unwrap();
        let plan = vec![PlannedDownload {
            key: "llm_gguf",
            url: d.path().join("secret-gemma-Q4.gguf").to_string_lossy().into(),
            dest: d.path().join("dest.gguf"),
            r2t2: false,
            sha256: None,
            runtime: None,
        }];
        let ui = Arc::new(crate::flow::tests::FakeUi::default());
        let e = run_downloads(plan, ui).await.unwrap_err();
        assert_eq!(e, "download_failed");
        assert!(!e.contains("gguf") && !e.contains("gemma"), "{e}");
    }

    #[tokio::test]
    async fn validate_key_checks_models_endpoint() {
        let mut srv = mockito::Server::new_async().await;
        let ok = srv
            .mock("GET", "/v1/models")
            .match_header("authorization", "Bearer sk-good")
            .with_status(200)
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;
        let bad = srv
            .mock("GET", "/v1/models")
            .match_header("authorization", "Bearer sk-bad")
            .with_status(401)
            .with_body(r#"{"error":"bad key sk-bad"}"#)
            .create_async()
            .await;
        assert_eq!(validate_key(&srv.url(), "sk-good").await, Ok(()));
        let e = validate_key(&srv.url(), "sk-bad").await.unwrap_err();
        assert_eq!(e, "invalid_key");
        ok.assert_async().await;
        bad.assert_async().await;
        let e = validate_key("http://127.0.0.1:9", "sk-secret-123").await.unwrap_err();
        assert!(e.starts_with("network"), "{e}");
        assert!(!e.contains("sk-secret-123"), "{e}");
    }
}
