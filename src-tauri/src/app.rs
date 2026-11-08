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
    AppBackend, LocalRuntime, MODELS_REQUIRED_BYTES, ModelsDirSource, OPENAI_BASE,
    R2T2_LICENSE_TEXT, dev_models_present, download_plan, resolve_model_set, resolve_models_dir,
    run_downloads, validate_key,
};
use crate::capture::AppContext;
use crate::flow::{Backend, Controller, Deps, SystemClock, Ui};
use crate::hookbin;
use crate::hotkey::{self, HotkeyMsg};
use crate::local::hardware::Tier;
use crate::local::models::record_acceptance;
use crate::overlay::{self, DownloadProgress, UiEvent, Version};
use crate::platform::{Credentials, WindowHandle};
use crate::recorder::RecorderThread;
use crate::settings::{
    CloseAction, Mode, Settings, autostart_supported, default_settings_path, start_hidden,
};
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
    /// Why autostart could not be registered (shown in Settings).
    pub autostart_error: Mutex<Option<String>>,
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
    /// Why autostart is not registered, when it could not be.
    pub autostart_error: Option<String>,
    /// Where the hook is installed (chosen folder or the default).
    pub hook_dir_resolved: String,
    /// Where models are downloaded (see `models_dir_source`).
    pub models_dir_resolved: String,
    /// "configured" | "default" | "dev".
    pub models_dir_source: &'static str,
    /// Free space a model download needs.
    pub models_required_bytes: u64,
    /// Hooks were moved to a newly chosen folder by this save.
    pub hooks_reinstalled: bool,
}

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn resolved_hook_dir(s: &Settings) -> PathBuf {
    hookbin::resolve_hook_dir(s.hook_dir.as_deref(), local_app_data().as_deref())
}

fn resolved_models(s: &Settings) -> (PathBuf, ModelsDirSource) {
    resolve_models_dir(s.models_dir.as_deref(), local_app_data().as_deref(), dev_models_present())
}

fn view(state: &AppState, hooks_reinstalled: bool) -> SettingsView {
    let settings = state.snapshot();
    let (models, source) = resolved_models(&settings);
    SettingsView {
        hook_dir_resolved: resolved_hook_dir(&settings).display().to_string(),
        models_dir_resolved: models.display().to_string(),
        models_dir_source: source.as_str(),
        models_required_bytes: MODELS_REQUIRED_BYTES,
        hooks_reinstalled,
        autostart_error: state
            .autostart_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        resolved_lang: lang_str(state.lang()),
        hotkey_registered: state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        hotkey_error: state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        settings,
    }
}

#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> SettingsView {
    view(&state, false)
}

/// Enables/disables the Windows autostart entry. Debug builds refuse: their exe
/// lives in `target\debug` and must not end up in the user's Run key.
fn sync_autostart<R: Runtime>(app: &AppHandle<R>, enable: bool) -> Result<(), String> {
    if enable && !autostart_supported(cfg!(debug_assertions)) {
        return Err("autostart_dev_build".into());
    }
    use tauri_plugin_autostart::ManagerExt;
    let al = app.autolaunch();
    let r = if enable { al.enable() } else { al.disable() };
    r.map_err(|e| format!("autostart_failed: {e}"))
}

fn normalize_optional(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Saves settings. `models_dir_action`: None (ask when the old folder has
/// models), `"keep_old"` or `"redownload"`.
#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    settings: Settings,
    models_dir_action: Option<String>,
) -> Result<SettingsView, String> {
    settings.validate()?;
    let old = state.snapshot();
    let mut new = settings;
    new.hook_dir = normalize_optional(new.hook_dir);
    new.models_dir = normalize_optional(new.models_dir);
    // Only start_download records a license acceptance.
    new.license = old.license.clone();
    new.hotkey = hotkey::normalize(&new.hotkey)?;

    let (old_models, _) = resolved_models(&old);
    let (mut new_models, _) = resolved_models(&new);
    let old_hook_dir = resolved_hook_dir(&old);
    let new_hook_dir = resolved_hook_dir(&new);

    // A folder change never moves gigabytes silently: make the user choose.
    let mut models_dir_changed = old_models != new_models;
    if crate::backend::models_dir_change_needs_choice(&old_models, &new_models) {
        match models_dir_action.as_deref() {
            Some("keep_old") => {
                new.models_dir = old.models_dir.clone();
                new_models = old_models.clone();
                models_dir_changed = false;
            }
            Some("redownload") => {}
            _ => return Err("models_dir_has_files".into()),
        }
    }

    // Validate/create the chosen folders before saving anything.
    crate::settings::ensure_dir_writable(&new_models).map_err(|e| format!("models_dir: {e}"))?;
    let hook_dir_changed = old_hook_dir != new_hook_dir;
    if hook_dir_changed {
        crate::settings::ensure_dir_writable(&new_hook_dir)
            .map_err(|e| format!("hook_dir: {e}"))?;
        let new_exe = hookbin::exe_in(&new_hook_dir);
        match hook_source() {
            Some(src) => {
                hookbin::stage(&src, &new_exe).map_err(|e| format!("hook_copy_failed: {e}"))?;
            }
            // No shipped hook and nothing installed yet: the setting alone is
            // harmless; a later install reports the missing binary.
            None if hookbin::is_exe(&new_exe) => {}
            None if hooks_installed(&claude_settings_path(), &hookbin::exe_in(&old_hook_dir)) => {
                return Err("hook_exe_missing".into());
            }
            None => {}
        }
    }

    // Autostart is an OS side effect: roll it back rather than saving a toggle
    // that does not match reality.
    if new.autostart != old.autostart {
        if let Err(e) = sync_autostart(&app, new.autostart) {
            *state.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
            return Err(e);
        }
        *state.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    // Hooks may be moved to the newly chosen folder by the save closure below.
    let mut hooks_reinstalled = false;
    {
        // Register (also retried when the earlier registration failed), then save;
        // a failed save restores the previous registration.
        let mut active = state.hotkey.lock().unwrap_or_else(|e| e.into_inner());
        let reg = hotkey::PluginRegistrar(&app);
        let save_path = state.settings_path.clone();
        let old_for_rollback = old.clone();
        let new_for_save = new.clone();
        let old_exe = hookbin::exe_in(&old_hook_dir);
        let new_exe = hookbin::exe_in(&new_hook_dir);
        let reinstalled = &mut hooks_reinstalled;
        let res = hotkey::apply(&reg, active.as_deref(), &new_for_save.hotkey, || {
            new_for_save.save_to(&save_path).map_err(|e| format!("save_failed: {e}"))?;
            if hook_dir_changed {
                match vtext_core::hook_install::reregister_hooks(
                    &claude_settings_path(),
                    &old_exe,
                    &new_exe,
                ) {
                    Ok(v) => *reinstalled = v,
                    Err(e) => {
                        // The old registration is untouched; restore the file too.
                        let _ = old_for_rollback.save_to(&save_path);
                        return Err(format!("hook_reregister_failed: {e}"));
                    }
                }
            }
            Ok(())
        });
        match res {
            Ok(h) => {
                *active = Some(h);
                *state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(e) => {
                // The settings file was rolled back (hook re-registration
                // failure) or never written; undo the autostart side effect too.
                if new.autostart != old.autostart {
                    let _ = sync_autostart(&app, old.autostart);
                }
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
    // Leaving local mode or new model files: drop the servers.
    if (old.mode == Mode::Local && new.mode != Mode::Local) || new.model_urls != old.model_urls {
        state.local.stop();
    }
    // A new models folder also needs fresh servers (they hold the old files).
    if models_dir_changed {
        state.local.set_models_dir(new_models.clone());
    }
    *state.settings.write().unwrap_or_else(|e| e.into_inner()) = new.clone();
    tray::set_tooltip(&app, &new.hotkey, new.mode, state.lang());
    if new.output_lang != old.output_lang {
        tray::set_lang(&app, state.lang());
    }
    Ok(view(&state, hooks_reinstalled))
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
    /// Installed hook path registered in Claude Code (the chosen folder's
    /// `vtext-hook.exe`, else `%LOCALAPPDATA%\vText\bin\vtext-hook.exe`).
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

fn hooks_status(s: &Settings) -> HooksStatus {
    let (settings, exe) = (claude_settings_path(), hookbin::exe_in(&resolved_hook_dir(s)));
    HooksStatus {
        installed: hooks_installed(&settings, &exe),
        hook_exe: exe.display().to_string(),
        hook_exe_found: hookbin::is_exe(&exe) || hook_source().is_some(),
        settings_path: settings.display().to_string(),
    }
}

/// Copies the shipped hook to the chosen (or default) folder when newer and
/// registers that path in Claude Code's settings.json.
fn do_install_hooks(state: &AppState) -> Result<HooksStatus, String> {
    let s = state.snapshot();
    let dir = resolved_hook_dir(&s);
    crate::settings::ensure_dir_writable(&dir).map_err(|e| format!("hook_dir: {e}"))?;
    let dest = hookbin::exe_in(&dir);
    match hook_source() {
        Some(src) => {
            hookbin::stage(&src, &dest).map_err(|e| format!("hook_copy_failed: {e}"))?;
        }
        None if hookbin::is_exe(&dest) => {}
        None => return Err("hook_exe_missing".into()),
    }
    install_hooks(&claude_settings_path(), &dest).map_err(|e| format!("install_failed: {e}"))?;
    Ok(hooks_status(&s))
}

#[tauri::command]
pub fn install_claude_hooks(state: tauri::State<'_, AppState>) -> Result<HooksStatus, String> {
    do_install_hooks(&state)
}

#[tauri::command]
pub fn uninstall_claude_hooks(state: tauri::State<'_, AppState>) -> Result<HooksStatus, String> {
    uninstall_hooks(&claude_settings_path()).map_err(|e| format!("uninstall_failed: {e}"))?;
    Ok(hooks_status(&state.snapshot()))
}

#[tauri::command]
pub fn claude_hooks_status(state: tauri::State<'_, AppState>) -> HooksStatus {
    hooks_status(&state.snapshot())
}

/// Tray "Install Claude Code hooks": install, report via the `hooks` event, open settings.
pub fn install_hooks_from_tray<R: Runtime>(app: &AppHandle<R>) {
    let ev = match app.try_state::<AppState>() {
        Some(st) => match do_install_hooks(&st) {
            Ok(s) => UiEvent::Hooks { installed: s.installed, message: String::new() },
            Err(e) => {
                eprintln!("vtext: {e}");
                UiEvent::Hooks { installed: false, message: e }
            }
        },
        None => UiEvent::Hooks { installed: false, message: "app_state_missing".into() },
    };
    let _ = app.emit(ev.name(), ev.payload());
    overlay::show_settings(app);
}

/// Picks a folder with the native dialog; None when cancelled.
#[tauri::command]
pub async fn pick_folder(
    app: AppHandle,
    title: Option<String>,
    default_path: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut b = app.dialog().file();
    if let Some(t) = title.filter(|t| !t.is_empty()) {
        b = b.set_title(t);
    }
    if let Some(d) = default_path.filter(|d| !d.is_empty()) {
        b = b.set_directory(d);
    }
    b.pick_folder(move |picked| {
        let _ = tx.send(picked);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.display().to_string()))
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
pub struct LocalStatus {
    /// "gpu" | "gpu_small" | "cpu".
    pub tier: &'static str,
    pub models_dir: String,
    /// "configured" | "default" | "dev".
    pub models_dir_source: &'static str,
    /// Free space a download needs.
    pub models_required_bytes: u64,
    /// All files available (downloaded, or local dev sources) and llama-server found.
    pub ready: bool,
    /// How many model files a download would fetch (no names in the UI).
    pub missing: Option<usize>,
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
        let (models_dir, source) = resolved_models(&s);
        let resolved = resolve_model_set(tier, &s.model_urls, &models_dir);
        let missing = resolved.as_ref().err();
        LocalStatus {
            tier: match tier {
                Tier::Gpu => "gpu",
                Tier::GpuSmall => "gpu_small",
                Tier::Cpu => "cpu",
            },
            models_dir: models_dir.display().to_string(),
            models_dir_source: source.as_str(),
            models_required_bytes: MODELS_REQUIRED_BYTES,
            ready: resolved.is_ok(),
            missing: missing.map(|m| m.models.len()).filter(|n| *n > 0),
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
    let (models_dir, _) = resolved_models(&s);
    download_plan(tier, &s.model_urls, &models_dir, &s.license)
}

// ---- lifecycle ----

pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(st) = app.try_state::<AppState>() {
        st.local.stop();
    }
    app.exit(0);
}

/// Persists a "remember my choice" close action without touching other fields.
fn remember_close_action<R: Runtime>(app: &AppHandle<R>, action: CloseAction) {
    let Some(st) = app.try_state::<AppState>() else { return };
    let mut s = st.snapshot();
    if s.close_action == action {
        return;
    }
    s.close_action = action;
    if s.save_to(&st.settings_path).is_ok() {
        *st.settings.write().unwrap_or_else(|e| e.into_inner()) = s;
    }
}

/// Window close button: hide, quit, or ask first. Our own `hide()` calls do not
/// fire CloseRequested, so only real user closes reach here.
fn install_close_handler<R: Runtime>(app: &AppHandle<R>, w: &tauri::WebviewWindow<R>) {
    let app = app.clone();
    let win = w.clone();
    w.on_window_event(move |e| {
        let WindowEvent::CloseRequested { api, .. } = e else { return };
        api.prevent_close();
        let Some(st) = app.try_state::<AppState>() else {
            let _ = win.hide();
            return;
        };
        match st.snapshot().close_action {
            CloseAction::Hide => {
                let _ = win.hide();
            }
            CloseAction::Quit => quit(&app),
            CloseAction::Ask => {
                #[cfg(windows)]
                let answer = crate::platform::windows::dialog::ask_close(
                    win.hwnd().ok().map(|h| h.0 as isize),
                    st.lang(),
                );
                #[cfg(not(windows))]
                let answer: Option<(crate::settings::CloseChoice, bool)> = None;
                match answer {
                    Some((choice, remember)) => {
                        if remember {
                            let action = match choice {
                                crate::settings::CloseChoice::Quit => CloseAction::Quit,
                                crate::settings::CloseChoice::Hide => CloseAction::Hide,
                            };
                            remember_close_action(&app, action);
                        }
                        match choice {
                            crate::settings::CloseChoice::Quit => quit(&app),
                            crate::settings::CloseChoice::Hide => {
                                let _ = win.hide();
                            }
                        }
                    }
                    None => {
                        let _ = win.hide();
                    }
                }
            }
        }
    });
}

pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let settings_path = default_settings_path().ok_or("APPDATA is not set")?;
    let settings = Settings::load_from(&settings_path);
    let hidden = start_hidden(&std::env::args().collect::<Vec<_>>());

    let p = crate::platform::default_platform();
    let creds: Arc<dyn Credentials + Send + Sync> = Arc::from(p.credentials);
    let clock = Arc::new(SystemClock);
    let recorder = Arc::new(RecorderThread::spawn(
        settings.mic.clone(),
        crate::platform::windows::audio::CpalRecorder::new,
    ));
    let (models_dir, _) = resolved_models(&settings);
    let local = Arc::new(LocalRuntime::new(models_dir));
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
        autostart_error: Mutex::new(None),
    });

    tray::build(&handle, backend.lang())?;
    tray::set_tooltip(&handle, &snapshot.hotkey, snapshot.mode, backend.lang());

    // Autostart is on by default. Register at this first real launch; a failure
    // is reported in Settings and never blocks startup/onboarding.
    {
        let st = app.state::<AppState>();
        let mut cur = st.snapshot();
        if cur.autostart {
            if let Err(e) = sync_autostart(&handle, true) {
                eprintln!("vtext: autostart: {e}");
                cur.autostart = false;
                let _ = cur.save_to(&st.settings_path);
                *st.settings.write().unwrap_or_else(|e| e.into_inner()) = cur;
                *st.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
        }
    }

    let reg = hotkey::PluginRegistrar(&handle);
    let mut show_settings = !snapshot.onboarded && !hidden;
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
            // A hotkey problem must be visible on a real launch, but an
            // autostart launch stays hidden (the tray tooltip still reports it).
            show_settings |= !hidden;
        }
    }

    // Closing any window hides it to the tray, asks, or quits (close_action).
    for (_label, w) in app.webview_windows() {
        install_close_handler(&handle, &w);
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
