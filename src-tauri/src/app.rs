//! App state, the Tauri UI sink, Tauri commands and startup wiring.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, Runtime, WindowEvent};
use vtext_core::hook_install::{hooks_installed, install_hooks, uninstall_hooks};
use vtext_core::prompt::lang::Lang;

use crate::backend::{
    AppBackend, LocalRuntime, OPENAI_BASE, R2T2_LICENSE_TEXT, default_models_dir, download_plan,
    resolve_model_set, run_downloads, validate_key,
};
use crate::capture::AppContext;
use crate::flow::{Backend, Controller, Deps, SystemClock, Ui};
use crate::hookbin;
use crate::hotkey::{self, HotkeyMsg};
use crate::local::hardware::Tier;
use crate::local::models::{models_for, record_acceptance};
use crate::overlay::{self, DownloadProgress, SETTINGS_LABEL, UiEvent, Version};
use crate::platform::{Credentials, WindowHandle};
use crate::recorder::RecorderThread;
use crate::settings::{Mode, Settings, default_settings_path};
use crate::tray;

/// Emits events to all windows and drives the overlay window.
pub struct TauriUi<R: Runtime> {
    pub app: AppHandle<R>,
}

impl<R: Runtime> Ui for TauriUi<R> {
    fn emit(&self, ev: UiEvent) {
        let _ = self.app.emit(ev.name(), ev.payload());
    }
    fn show_overlay(&self, focus: bool) {
        overlay::show_overlay(&self.app, focus);
    }
    fn hide_overlay(&self) {
        overlay::hide_overlay(&self.app);
    }
    fn owns_window(&self, h: WindowHandle) -> bool {
        h.0 != 0
            && self
                .app
                .webview_windows()
                .values()
                .any(|w| w.hwnd().map(|x| x.0 as isize == h.0).unwrap_or(false))
    }
}

pub struct AppState {
    pub settings: Arc<RwLock<Settings>>,
    pub settings_path: PathBuf,
    pub controller: Arc<Controller>,
    pub backend: Arc<AppBackend>,
    pub creds: Arc<dyn Credentials + Send + Sync>,
    pub local: Arc<LocalRuntime>,
    pub recorder: Arc<RecorderThread>,
    pub ui: Arc<dyn Ui>,
    pub downloading: Arc<AtomicBool>,
    pub hotkey_tx: std::sync::mpsc::Sender<HotkeyMsg>,
    /// The hotkey currently registered (None: registration failed).
    pub hotkey: Mutex<Option<String>>,
    /// Why the configured hotkey is not registered (localized), if it is not.
    pub hotkey_error: Mutex<Option<String>>,
}

impl AppState {
    fn snapshot(&self) -> Settings {
        self.settings.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn lang(&self) -> Lang {
        self.backend.lang()
    }
}

fn lang_str(l: Lang) -> &'static str {
    match l {
        Lang::Zh => "zh",
        Lang::En => "en",
    }
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---- settings ----

#[derive(Serialize)]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: Settings,
    /// Effective UI / output language ("zh" | "en").
    pub resolved_lang: &'static str,
    /// The hotkey is registered with the OS (false: taken by another app).
    pub hotkey_registered: bool,
    /// Localized reason when it is not registered.
    pub hotkey_error: Option<String>,
}

fn view(state: &AppState) -> SettingsView {
    SettingsView {
        settings: state.snapshot(),
        resolved_lang: lang_str(state.lang()),
        hotkey_registered: state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        hotkey_error: state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
    }
}

#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> SettingsView {
    view(&state)
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<SettingsView, String> {
    settings.validate()?;
    let old = state.snapshot();
    let mut new = settings;
    // Only start_download records a license acceptance.
    new.license = old.license.clone();
    {
        // Register (also retried when the earlier registration failed), then save;
        // a failed save restores the previous registration.
        let mut active = state.hotkey.lock().unwrap_or_else(|e| e.into_inner());
        let reg = hotkey::PluginRegistrar(&app);
        let res = hotkey::apply(&reg, active.as_deref(), &new.hotkey, || {
            new.save_to(&state.settings_path).map_err(|e| format!("save_failed: {e}"))
        });
        match res {
            Ok(h) => {
                *active = Some(h);
                *state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                if let Some(t) = app.tray_by_id(tray::TRAY_ID) {
                    let _ = t.set_tooltip(Some("vText"));
                }
            }
            Err(e) => {
                if e.starts_with("hotkey_unavailable") {
                    *state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(hotkey::unavailable_message(state.lang(), &new.hotkey));
                }
                return Err(e);
            }
        }
    }
    if new.mic != old.mic {
        state.recorder.set_device(new.mic.clone());
    }
    // Leaving local mode, or new model files: drop the servers (restarted lazily).
    if (old.mode == Mode::Local && new.mode != Mode::Local) || new.model_urls != old.model_urls {
        state.local.stop();
    }
    *state.settings.write().unwrap_or_else(|e| e.into_inner()) = new.clone();
    if new.output_lang != old.output_lang {
        tray::set_lang(&app, state.lang());
    }
    Ok(view(&state))
}

// ---- API key ----

#[tauri::command]
pub async fn set_api_key(state: tauri::State<'_, AppState>, key: String) -> Result<(), String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("empty_key".into());
    }
    validate_key(OPENAI_BASE, &key).await?;
    let creds = state.creds.clone();
    tauri::async_runtime::spawn_blocking(move || creds.set(&key))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("store_failed: {e}"))
}

#[tauri::command]
pub async fn has_api_key(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let creds = state.creds.clone();
    let k = tauri::async_runtime::spawn_blocking(move || creds.get()).await.map_err(|e| e.to_string())?;
    Ok(matches!(k, Ok(Some(k)) if !k.trim().is_empty()))
}

// ---- Claude Code hooks ----

#[derive(Serialize)]
pub struct HooksStatus {
    pub installed: bool,
    /// Installed hook path registered in Claude Code (`%LOCALAPPDATA%\vText\bin\vtext-hook.exe`).
    pub hook_exe: String,
    /// A hook binary is available (installed copy or shipped with the app).
    pub hook_exe_found: bool,
    pub settings_path: String,
}

/// `%CLAUDE_CONFIG_DIR%\settings.json`, else `%USERPROFILE%\.claude\settings.json`.
fn claude_settings_path() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("settings.json"),
        None => std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(".claude")
            .join("settings.json"),
    }
}

/// Hook binary shipped with this app (sidecar or cargo output next to the exe).
fn hook_source() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    hookbin::find_source(exe.parent()?)
}

fn hooks_status() -> HooksStatus {
    let (settings, exe) = (claude_settings_path(), hookbin::default_installed_path());
    HooksStatus {
        installed: hooks_installed(&settings, &exe),
        hook_exe: exe.display().to_string(),
        hook_exe_found: hookbin::is_exe(&exe) || hook_source().is_some(),
        settings_path: settings.display().to_string(),
    }
}

/// Copies the shipped hook to the stable per-user path (if newer) and
/// registers that path in Claude Code's settings.json.
fn do_install_hooks() -> Result<HooksStatus, String> {
    let dest = hookbin::default_installed_path();
    match hook_source() {
        Some(src) => {
            hookbin::stage(&src, &dest).map_err(|e| format!("hook_copy_failed: {e}"))?;
        }
        None if hookbin::is_exe(&dest) => {}
        None => return Err("hook_exe_missing".into()),
    }
    install_hooks(&claude_settings_path(), &dest).map_err(|e| format!("install_failed: {e}"))?;
    Ok(hooks_status())
}

#[tauri::command]
pub fn install_claude_hooks() -> Result<HooksStatus, String> {
    do_install_hooks()
}

#[tauri::command]
pub fn uninstall_claude_hooks() -> Result<HooksStatus, String> {
    uninstall_hooks(&claude_settings_path()).map_err(|e| format!("uninstall_failed: {e}"))?;
    Ok(hooks_status())
}

#[tauri::command]
pub fn claude_hooks_status() -> HooksStatus {
    hooks_status()
}

/// Tray "Install Claude Code hooks": install, report via the `hooks` event, open settings.
pub fn install_hooks_from_tray<R: Runtime>(app: &AppHandle<R>) {
    let ev = match do_install_hooks() {
        Ok(s) => UiEvent::Hooks { installed: s.installed, message: String::new() },
        Err(e) => {
            eprintln!("vtext: {e}");
            UiEvent::Hooks { installed: false, message: e }
        }
    };
    let _ = app.emit(ev.name(), ev.payload());
    overlay::show_settings(app);
}

// ---- sessions, overlay actions ----

#[derive(Serialize)]
pub struct SessionView {
    pub id: String,
    pub agent: String,
    pub label: String,
    pub cwd: String,
    /// Unix seconds of the last user turn.
    pub last_user_ts: u64,
    pub current: bool,
}

#[tauri::command]
pub async fn list_sessions(state: tauri::State<'_, AppState>) -> Result<Vec<SessionView>, String> {
    let c = state.controller.clone();
    let (list, current) = tauri::async_runtime::spawn_blocking(move || c.sessions()).await.map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|s| SessionView {
            current: current.as_deref() == Some(s.session_id.as_str()),
            last_user_ts: s.last_user_ts.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            id: s.session_id,
            agent: s.agent,
            label: s.label,
            cwd: s.cwd,
        })
        .collect())
}

#[tauri::command]
pub async fn pick_session(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    let c = state.controller.clone();
    tauri::async_runtime::spawn_blocking(move || c.pick_session(&id)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn choose(state: tauri::State<'_, AppState>, version: String) -> Result<(), String> {
    let v = Version::parse(&version).ok_or_else(|| format!("unknown version {version:?}"))?;
    let c = state.controller.clone();
    tauri::async_runtime::spawn_blocking(move || c.choose(v)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn cancel(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let c = state.controller.clone();
    tauri::async_runtime::spawn_blocking(move || c.cancel()).await.map_err(|e| e.to_string())
}

// ---- local mode ----

#[derive(Serialize)]
pub struct LocalFile {
    pub key: &'static str,
    pub path: String,
    pub present: bool,
}

#[derive(Serialize)]
pub struct LocalStatus {
    /// "gpu" | "cpu".
    pub tier: &'static str,
    /// Cleanup model for the tier.
    pub llm: &'static str,
    pub models_dir: String,
    /// Downloaded copies under `models_dir`.
    pub files: Vec<LocalFile>,
    /// All files available (downloaded, or local dev sources) and llama-server found.
    pub ready: bool,
    /// Missing model files (keys, comma separated): what a download would fetch.
    pub missing: Option<String>,
    /// llama-server(.exe) path looked for, when it is not there (not downloadable:
    /// the user sets `server_dir`).
    pub server_missing: Option<String>,
    pub license_accepted: bool,
    pub running: bool,
    pub starting: bool,
    pub downloading: bool,
}

#[tauri::command]
pub async fn local_status(state: tauri::State<'_, AppState>) -> Result<LocalStatus, String> {
    let s = state.snapshot();
    let local = state.local.clone();
    let downloading = state.downloading.load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let tier = local.tier();
        let dl = models_for(tier, Some(local.models_dir()), None);
        let files = [("asr_gguf", dl.asr_gguf), ("asr_mmproj", dl.asr_mmproj), ("llm_gguf", dl.llm_gguf)]
            .into_iter()
            .map(|(key, p)| LocalFile { key, present: p.is_file(), path: p.display().to_string() })
            .collect();
        let resolved = resolve_model_set(tier, &s.model_urls, local.models_dir());
        let missing = resolved.as_ref().err();
        LocalStatus {
            tier: match tier {
                Tier::Gpu => "gpu",
                Tier::GpuSmall => "gpu_small",
                Tier::Cpu => "cpu",
            },
            llm: if tier == Tier::Gpu { "Gemma 4 E4B" } else { "Qwen3.5-2B" },
            models_dir: local.models_dir().display().to_string(),
            files,
            ready: resolved.is_ok(),
            missing: missing.and_then(|m| m.models_list()),
            server_missing: missing.and_then(|m| m.server.as_ref()).map(|p| p.display().to_string()),
            license_accepted: crate::local::models::license_accepted(&s.license, R2T2_LICENSE_TEXT),
            running: local.running(),
            starting: local.starting(),
            downloading,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// Full R2T2 license text (notice + zh + en), shown before the download.
#[tauri::command]
pub fn r2t2_license() -> &'static str {
    R2T2_LICENSE_TEXT
}

/// Downloads the missing local model files in the background (`download`
/// events). `accept_license = true` records the R2T2 license acceptance first;
/// without a recorded acceptance of the current text the R2T2 files are refused.
#[tauri::command]
pub async fn start_download(state: tauri::State<'_, AppState>, accept_license: Option<bool>) -> Result<(), String> {
    if state.downloading.swap(true, Ordering::SeqCst) {
        return Err("already_downloading".into());
    }
    let res = prepare_download(&state, accept_license.unwrap_or(false)).await;
    let plan = match res {
        Ok(p) => p,
        Err(e) => {
            state.downloading.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    let ui = state.ui.clone();
    let flag = state.downloading.clone();
    tauri::async_runtime::spawn(async move {
        let r = run_downloads(plan, ui.clone()).await;
        flag.store(false, Ordering::SeqCst);
        let (st, message) = match r {
            Ok(()) => ("done", String::new()),
            Err(e) => ("failed", e),
        };
        ui.emit(UiEvent::Download(DownloadProgress { state: st, file: String::new(), done: 0, total: 0, message }));
    });
    Ok(())
}

async fn prepare_download(
    state: &AppState,
    accept: bool,
) -> Result<Vec<crate::backend::PlannedDownload>, String> {
    if accept {
        let mut s = state.snapshot();
        record_acceptance(&mut s.license, R2T2_LICENSE_TEXT, now_unix());
        s.save_to(&state.settings_path).map_err(|e| format!("save_failed: {e}"))?;
        *state.settings.write().unwrap_or_else(|e| e.into_inner()) = s;
    }
    let s = state.snapshot();
    let local = state.local.clone();
    let tier = tauri::async_runtime::spawn_blocking(move || local.tier()).await.map_err(|e| e.to_string())?;
    download_plan(tier, &s.model_urls, state.local.models_dir(), &s.license)
}

// ---- lifecycle ----

pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(st) = app.try_state::<AppState>() {
        st.local.stop();
    }
    app.exit(0);
}

pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let settings_path = default_settings_path().ok_or("APPDATA is not set")?;
    let settings = Settings::load_from(&settings_path);

    let p = crate::platform::default_platform();
    let creds: Arc<dyn Credentials + Send + Sync> = Arc::from(p.credentials);
    let clock = Arc::new(SystemClock);
    let recorder = Arc::new(RecorderThread::spawn(
        settings.mic.clone(),
        crate::platform::windows::audio::CpalRecorder::new,
    ));
    let local = Arc::new(LocalRuntime::new(default_models_dir()));
    {
        // Warm the tier cache (nvidia-smi can take seconds).
        let l = local.clone();
        std::thread::spawn(move || {
            l.tier();
        });
    }
    let settings = Arc::new(RwLock::new(settings));
    let ui: Arc<dyn Ui> = Arc::new(TauriUi { app: handle.clone() });
    let backend = Arc::new(AppBackend {
        settings: settings.clone(),
        creds: creds.clone(),
        local: local.clone(),
        openai_base: OPENAI_BASE.into(),
    });
    let controller = Controller::new(
        Deps {
            recorder: recorder.clone(),
            context: Arc::new(AppContext::new(Arc::from(p.terminal), clock.clone())),
            backend: backend.clone(),
            ui: ui.clone(),
            clock,
            clipboard: Arc::from(p.clipboard),
            focus: Arc::from(p.focus),
        },
        tauri::async_runtime::handle().inner().clone(),
    );
    let hotkey_tx = hotkey::spawn_worker(controller.clone());
    let snapshot = settings.read().unwrap_or_else(|e| e.into_inner()).clone();
    app.manage(AppState {
        settings,
        settings_path,
        controller,
        backend: backend.clone(),
        creds,
        local,
        recorder,
        ui,
        downloading: Arc::new(AtomicBool::new(false)),
        hotkey_tx,
        hotkey: Mutex::new(None),
        hotkey_error: Mutex::new(None),
    });

    tray::build(&handle, backend.lang())?;
    let reg = hotkey::PluginRegistrar(&handle);
    let mut show_settings = !snapshot.onboarded;
    match hotkey::Registrar::register(&reg, &snapshot.hotkey) {
        Ok(()) => {
            *app.state::<AppState>().hotkey.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot.hotkey.clone());
            eprintln!("vtext: hotkey {} registered", snapshot.hotkey);
        }
        Err(e) => {
            // Not silent: the reason goes to the settings window (shown now,
            // also via get_settings.hotkey_error), the tray tooltip and an event.
            eprintln!("vtext: hotkey {}: {e}", snapshot.hotkey);
            let msg = hotkey::unavailable_message(backend.lang(), &snapshot.hotkey);
            *app.state::<AppState>().hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
            if let Some(t) = handle.tray_by_id(tray::TRAY_ID) {
                let _ = t.set_tooltip(Some(format!("vText: {msg}")));
            }
            let st = app.state::<AppState>();
            st.ui.emit(UiEvent::Status { key: "hotkey_unavailable".into(), message: msg.clone() });
            st.ui.emit(UiEvent::Error { message: msg });
            show_settings = true;
        }
    }

    // The settings window hides instead of closing: the app lives in the tray.
    if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
        let w2 = w.clone();
        w.on_window_event(move |e| {
            if let WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w2.hide();
            }
        });
    }
    if show_settings {
        overlay::show_settings(&handle);
    }
    Ok(())
}

pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, ev: RunEvent) {
    match ev {
        // Closing windows must not quit the tray app; only Quit (explicit code) does.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        RunEvent::Exit => {
            if let Some(st) = app.try_state::<AppState>() {
                st.local.stop();
            }
        }
        _ => {}
    }
}
