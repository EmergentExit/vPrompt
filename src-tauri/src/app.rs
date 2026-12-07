//! App state, the Tauri UI sink, Tauri commands and startup wiring.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, Runtime, WindowEvent};
use vprompt_core::hook_install::{hooks_installed, install_hooks, uninstall_hooks};
use vprompt_core::prompt::lang::Lang;

use crate::backend::{
    AppBackend, LocalRuntime, MODELS_REQUIRED_BYTES, ModelsDirSource, OPENAI_BASE,
    R2T2_LICENSE_TEXT, TierSizes, dev_models_present, download_plan, resolve_model_set,
    resolve_models_dir, run_downloads, tier_sizes, validate_key,
};
use crate::capture::AppContext;
use crate::flow::{Backend, Controller, Deps, SystemClock, Ui};
use crate::hookbin;
use crate::hotkey::{self, HotkeyMsg};
use crate::local::hardware::{LocalTierPref, Tier, choose_tier, saved_setup, vram_mib_now};
use crate::local::models::record_acceptance;
use crate::overlay::{self, DownloadProgress, UiEvent, Version};
use crate::platform::{Credentials, WindowHandle};
use crate::recorder::RecorderThread;
use crate::settings::{
    AutostartFix, CloseAction, Mode, Settings, autostart_fix, autostart_supported, default_settings_path, show_window_at_start, start_hidden,
};
use crate::tray;

/// Emits events to all windows and drives the overlay window. The handle is
/// filled in at the start of `setup`; before that every call is a no-op, so a
/// command that arrives before setup finishes cannot panic.
pub struct LazyUi<R: Runtime> {
    slot: Arc<OnceLock<AppHandle<R>>>,
}

impl<R: Runtime> LazyUi<R> {
    pub fn new() -> (Arc<Self>, Arc<OnceLock<AppHandle<R>>>) {
        let slot = Arc::new(OnceLock::new());
        (Arc::new(Self { slot: slot.clone() }), slot)
    }
}

impl<R: Runtime> Ui for LazyUi<R> {
    fn emit(&self, ev: UiEvent) {
        if let Some(app) = self.slot.get() {
            let _ = app.emit(ev.name(), ev.payload());
        }
    }
    fn show_overlay(&self, focus: bool) {
        if let Some(app) = self.slot.get() {
            overlay::show_overlay(app, focus);
        }
    }
    fn show_reply_overlay(&self, focus: bool) {
        if let Some(app) = self.slot.get() {
            overlay::show_overlay_sized(app, focus, overlay::REPLY_SIZE);
        }
    }
    fn hide_overlay(&self) {
        if let Some(app) = self.slot.get() {
            overlay::hide_overlay(app);
        }
    }
    fn owns_window(&self, h: WindowHandle) -> bool {
        self.slot.get().is_some_and(|app| crate::platform::is_own_window(app, h))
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
    /// Caret / focused-input probe for the overlay placement.
    pub anchor: Arc<dyn crate::platform::InputAnchor + Send + Sync>,
    pub downloading: Arc<AtomicBool>,
    pub hotkey_tx: std::sync::mpsc::Sender<HotkeyMsg>,
    /// The hotkey currently registered (None: registration failed).
    pub hotkey: Mutex<Option<String>>,
    /// Why the configured hotkey is not registered (localized), if it is not.
    pub hotkey_error: Mutex<Option<String>>,
    /// The reply hotkey currently registered (None: not registered).
    pub reply_hotkey: Mutex<Option<String>>,
    /// Id of the registered reply shortcut (0: none); the shortcut handler reads
    /// it lock-free (it runs on the main thread, as registration does).
    pub reply_shortcut_id: std::sync::atomic::AtomicU32,
    /// Why the reply hotkey is not registered (localized), if it is not.
    pub reply_hotkey_error: Mutex<Option<String>>,
    /// Why autostart could not be registered (shown in Settings).
    pub autostart_error: Mutex<Option<String>>,
    /// Detected VRAM in MiB (0 = no GPU); warmed once at startup.
    pub vram_mib: Arc<OnceLock<u64>>,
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

/// Logs a failing Tauri command (no secrets: callers pass messages only).
fn logged<T>(cmd: &str, r: Result<T, String>) -> Result<T, String> {
    if let Err(e) = &r {
        crate::logging::warn(&format!("command {cmd}: {e}"));
    }
    r
}

/// Saves the overlay's dragged position without touching the rest of Settings.
#[tauri::command]
pub async fn save_overlay_pos(state: tauri::State<'_, AppState>, kind: String, x: i32, y: i32) -> Result<(), String> {
    let kind = match kind.as_str() {
        "reply" => crate::overlay::OverlayKind::Reply,
        _ => crate::overlay::OverlayKind::Dictation,
    };
    let r = {
        let mut s = state.settings.write().unwrap_or_else(|e| e.into_inner());
        s.set_overlay_pos(kind, Some((x, y)));
        s.save_to(&state.settings_path).map_err(|e| e.to_string())
    };
    logged("save_overlay_pos", r)
}

/// Starts a drag of the overlay and saves where it was let go. Moves made by
/// the placement code never come through here, so they are never remembered.
#[tauri::command]
pub async fn begin_overlay_drag(app: tauri::AppHandle, state: tauri::State<'_, AppState>, kind: String) -> Result<(), String> {
    let kind = match kind.as_str() {
        "reply" => crate::overlay::OverlayKind::Reply,
        _ => crate::overlay::OverlayKind::Dictation,
    };
    let Some(w) = app.get_webview_window(crate::overlay::OVERLAY_LABEL) else { return Ok(()) };
    w.start_dragging().map_err(|e| e.to_string())?;
    let settings = state.settings.clone();
    let path = state.settings_path.clone();
    let app = app.clone();
    std::thread::spawn(move || {
        let (mut last, mut still) = (None, 0u32);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let Some(w) = app.get_webview_window(crate::overlay::OVERLAY_LABEL) else { return };
            let Ok(p) = w.outer_position() else { return };
            // macOS places the overlay in points: undo tao's scale factor.
            #[cfg(target_os = "macos")]
            let cur = crate::platform::macos::window::points_from_physical((p.x, p.y), w.scale_factor().unwrap_or(1.0));
            #[cfg(not(target_os = "macos"))]
            let cur = (p.x, p.y);
            let (n, done) = crate::overlay::drag_step(last, cur, still);
            (last, still) = (Some(cur), n);
            if done {
                let mut s = settings.write().unwrap_or_else(|e| e.into_inner());
                s.set_overlay_pos(kind, Some(cur));
                if let Err(e) = s.save_to(&path) {
                    crate::logging::warn(&format!("overlay position: {e}"));
                }
                return;
            }
        }
    });
    Ok(())
}

/// Opens the folder holding the lifecycle log (support).
#[tauri::command]
pub fn open_log_folder(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let file = crate::logging::default_log_path();
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_else(|| file.clone());
    let r = std::fs::create_dir_all(&dir)
        .map_err(|e| format!("log_dir_failed: {e}"))
        .and_then(|_| {
            app.opener()
                .open_path(dir.display().to_string(), None::<String>)
                .map_err(|e| format!("open_log_folder_failed: {e}"))
        })
        .map(|_| dir.display().to_string());
    logged("open_log_folder", r)
}

// ---- permissions ----

/// What the UI needs to guide the user through OS privacy permissions.
#[derive(Serialize)]
pub struct PermissionsStatus {
    /// "macos" | "windows"
    pub platform: &'static str,
    pub accessibility: bool,
    /// "granted" | "denied" | "not_determined"
    pub microphone: &'static str,
}

#[tauri::command]
pub fn permissions_status() -> PermissionsStatus {
    #[cfg(target_os = "macos")]
    let s = PermissionsStatus {
        platform: "macos",
        accessibility: crate::platform::macos::permissions::accessibility_trusted(),
        microphone: crate::platform::macos::permissions::mic_access().as_str(),
    };
    #[cfg(not(target_os = "macos"))]
    let s = PermissionsStatus { platform: "windows", accessibility: true, microphone: "granted" };
    // macOS only (Windows logs nothing new). The onboarding step polls this every
    // second: log only when the state changes.
    #[cfg(target_os = "macos")]
    {
        static LAST: Mutex<Option<(bool, &'static str)>> = Mutex::new(None);
        let cur = (s.accessibility, s.microphone);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last != Some(cur) {
            *last = Some(cur);
            crate::logging::info(&format!(
                "permissions: accessibility={} microphone={}",
                s.accessibility, s.microphone
            ));
        }
    }
    s
}

/// macOS: shows the Accessibility prompt and opens System Settings. No-op elsewhere.
#[tauri::command]
pub fn request_accessibility() {
    #[cfg(target_os = "macos")]
    crate::platform::macos::permissions::prompt_accessibility();
}

/// macOS: opens the Microphone privacy pane. No-op elsewhere.
#[tauri::command]
pub fn open_microphone_settings() {
    #[cfg(target_os = "macos")]
    crate::platform::macos::permissions::open_mic_settings();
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
    /// The reply hotkey is registered with the OS.
    pub reply_hotkey_registered: bool,
    /// Localized reason when the reply hotkey is not registered.
    pub reply_hotkey_error: Option<String>,
    /// Localized reason when it is not registered.
    pub hotkey_error: Option<String>,
    /// Why autostart is not registered, when it could not be.
    pub autostart_error: Option<String>,
    /// Where models are downloaded (see `models_dir_source`).
    pub models_dir_resolved: String,
    /// "configured" | "default" | "dev".
    pub models_dir_source: &'static str,
    /// Free space a model download needs.
    pub models_required_bytes: u64,
    /// Detected VRAM in MiB (0 = no GPU).
    pub vram_mib: u64,
    /// Approximate download size of each local setup.
    pub tier_sizes: TierSizes,
}

fn local_app_data() -> Option<PathBuf> {
    vprompt_core::paths::local_data_base()
}

fn resolved_hook_dir(s: &Settings) -> PathBuf {
    hookbin::resolve_hook_dir(s.hook_dir.as_deref(), local_app_data().as_deref())
}

fn resolved_models(s: &Settings) -> (PathBuf, ModelsDirSource) {
    resolve_models_dir(s.models_dir.as_deref(), local_app_data().as_deref(), dev_models_present())
}

fn detected_vram(state: &AppState) -> u64 {
    *state.vram_mib.get_or_init(vram_mib_now)
}

/// The setup to use for this machine and preference (unrunnable prefs fall back).
fn effective_tier(pref: LocalTierPref, vram: u64) -> Tier {
    choose_tier(pref, vram).0
}

fn view(state: &AppState) -> SettingsView {
    let settings = state.snapshot();
    let (models, source) = resolved_models(&settings);
    SettingsView {
        models_dir_resolved: models.display().to_string(),
        models_dir_source: source.as_str(),
        models_required_bytes: MODELS_REQUIRED_BYTES,
        vram_mib: detected_vram(state),
        tier_sizes: tier_sizes(&settings.model_urls),
        autostart_error: state
            .autostart_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        resolved_lang: lang_str(state.lang()),
        hotkey_registered: state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        hotkey_error: state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        reply_hotkey_registered: state.reply_hotkey.lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        reply_hotkey_error: state.reply_hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        settings,
    }
}

#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> SettingsView {
    view(&state)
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

/// Startup variant: no registry write when the entry already starts this exe;
/// a stale path (the app moved) is rewritten; an entry the user disabled in
/// Task Manager stays disabled.
fn ensure_autostart<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let supported = autostart_supported(cfg!(debug_assertions));
    let exe = std::env::current_exe().map_err(|e| format!("autostart_failed: {e}"))?;
    // The macOS plugin writes the canonicalized exe path (symlinks resolved).
    #[cfg(target_os = "macos")]
    let exe = exe.canonicalize().unwrap_or(exe);
    // The plugin writes "<exe> <args>" under the product name.
    let want = format!("{} --autostart", exe.display());
    let (entry, disabled) = crate::platform::autostart_entry(&app.package_info().name);
    match autostart_fix(entry.as_deref(), disabled, &want, supported) {
        AutostartFix::Keep => Ok(()),
        AutostartFix::UserDisabled => {
            crate::logging::info("autostart: disabled in Task Manager; left off");
            Ok(())
        }
        AutostartFix::Register if !supported => Err("autostart_dev_build".into()),
        AutostartFix::Register => {
            if entry.is_some() {
                crate::logging::info("autostart: entry pointed at another exe; rewritten");
            }
            app.autolaunch().enable().map_err(|e| format!("autostart_failed: {e}"))
        }
    }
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
    let r = save_settings_inner(app, state, settings, models_dir_action).await;
    logged("save_settings", r)
}

async fn save_settings_inner(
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
    new.project_dir = normalize_optional(new.project_dir);
    // Only start_download records a license acceptance.
    new.license = old.license.clone();
    new.hotkey = hotkey::normalize(&new.hotkey)?;
    new.reply_hotkey = hotkey::normalize(&new.reply_hotkey).map_err(|e| format!("reply_{e}"))?;
    if new.reply_hotkey == new.hotkey {
        return Err("reply_hotkey_same".into());
    }

    let (old_models, _) = resolved_models(&old);
    let (mut new_models, _) = resolved_models(&new);
    let old_hook_dir = resolved_hook_dir(&old);
    let new_hook_dir = resolved_hook_dir(&new);

    // A saved setup that this machine cannot run falls back to the best one.
    let vram = detected_vram(&state);
    let (stored_pref, tier, fell_back) = saved_setup(new.local_tier_pref, vram);
    if fell_back {
        crate::logging::warn(&format!(
            "local setup: pref {:?} is not runnable with {vram} MiB; using {tier:?}",
            new.local_tier_pref
        ));
    }
    new.local_tier_pref = stored_pref;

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

    // Validate/create a chosen folder only when it changed: a folder on a
    // disconnected drive must not block saving the hotkey or other settings.
    if models_dir_changed {
        crate::settings::ensure_dir_writable(&new_models)
            .map_err(|e| format!("models_dir: {e}"))?;
    }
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

    // Autostart is an OS side effect. A failure keeps the user's intent (the
    // toggle stays as chosen) and is retried on the next launch; the error is
    // shown in Settings but never blocks the rest of the save.
    if new.autostart != old.autostart {
        match sync_autostart(&app, new.autostart) {
            Ok(()) => *state.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = None,
            Err(e) => *state.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e),
        }
    }

    let old_exe = hookbin::exe_in(&old_hook_dir);
    let new_exe = hookbin::exe_in(&new_hook_dir);
    if new.onboarded || old.onboarded {
        let mut active = state.hotkey.lock().unwrap_or_else(|e| e.into_inner());
        let mut active_reply = state.reply_hotkey.lock().unwrap_or_else(|e| e.into_inner());
        let reg = hotkey::PluginRegistrar(&app);
        let save_path = state.settings_path.clone();
        let old_for_rollback = old.clone();
        let new_for_save = new.clone();
        let pair = [new_for_save.hotkey.as_str(), new_for_save.reply_hotkey.as_str()];
        let res = hotkey::apply_pair(&reg, [active.as_deref(), active_reply.as_deref()], pair, || {
            new_for_save.save_to(&save_path).map_err(|e| format!("save_failed: {e}"))?;
            if hook_dir_changed {
                match vprompt_core::hook_install::reregister_hooks(
                    &claude_settings_path(),
                    &old_exe,
                    &new_exe,
                ) {
                    Ok(true) => crate::logging::info("hook: re-registered after hook folder change"),
                    Ok(false) => {}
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
            Ok(hotkey::PairResult { hotkey: h, reply }) => {
                *active = Some(h);
                *state.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // A reply hotkey that cannot be registered does not block the save:
                // it is reported in Settings and stays inert.
                let reply_err = match reply {
                    Ok(r) => {
                        *active_reply = Some(r);
                        None
                    }
                    Err(e) => {
                        crate::logging::warn(&format!("reply hotkey {}: {e}", new.reply_hotkey));
                        *active_reply = None;
                        Some(hotkey::unavailable_message(state.lang(), &new.reply_hotkey))
                    }
                };
                state.reply_shortcut_id.store(hotkey::shortcut_id(active_reply.as_deref()), Ordering::SeqCst);
                *state.reply_hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = reply_err;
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
    } else {
        // Still onboarding: persist without registering/listening for the
        // global hotkey. Finish goes through the branch above.
        let save_path = state.settings_path.clone();
        new.save_to(&save_path).map_err(|e| format!("save_failed: {e}"))?;
        if hook_dir_changed {
            match vprompt_core::hook_install::reregister_hooks(
                &claude_settings_path(),
                &old_exe,
                &new_exe,
            ) {
                Ok(true) => crate::logging::info("hook: re-registered after hook folder change"),
                Ok(false) => {}
                Err(e) => {
                    let _ = old.save_to(&save_path);
                    return Err(format!("hook_reregister_failed: {e}"));
                }
            }
        }
        crate::logging::info("hotkey: registration deferred until onboarding finishes");
    }
    // The global hotkey is inert until onboarding is done; Finish enables it.
    state.controller.set_hotkey_enabled(new.onboarded);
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
    // A different local setup restarts the servers lazily.
    state.local.set_tier(tier);
    *state.settings.write().unwrap_or_else(|e| e.into_inner()) = new.clone();
    // Onboarding finished or local mode chosen with all files present: load
    // the models now (the startup preload only runs on later launches).
    if preload_after_save(&old, &new)
        && crate::backend::resolve_model_set(tier, &new.model_urls, &new_models).is_ok()
    {
        crate::logging::info("local setup: local mode ready, preloading models");
        state.backend.warm_up(state.ui.clone());
    }
    tray::set_tooltip(&app, &new.hotkey, new.mode, state.lang());
    if new.output_lang != old.output_lang {
        tray::set_lang(&app, state.lang());
    }
    Ok(view(&state))
}

// ---- API key ----

#[tauri::command]
pub async fn set_api_key(state: tauri::State<'_, AppState>, key: String) -> Result<(), String> {
    let r = set_api_key_inner(&state, key).await;
    logged("set_api_key", r)
}

async fn set_api_key_inner(state: &tauri::State<'_, AppState>, key: String) -> Result<(), String> {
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
    let r = tauri::async_runtime::spawn_blocking(move || creds.get())
        .await
        .map_err(|e| e.to_string());
    logged("has_api_key", r.map(|k| matches!(k, Ok(Some(k)) if !k.trim().is_empty())))
}

// ---- Claude Code hooks ----

#[derive(Serialize)]
pub struct HooksStatus {
    pub installed: bool,
    /// Installed hook path registered in Claude Code (the chosen folder's
    /// `vprompt-hook.exe`, else `%LOCALAPPDATA%\vPrompt\bin\vprompt-hook.exe`).
    pub hook_exe: String,
    /// A hook binary is available (installed copy or shipped with the app).
    pub hook_exe_found: bool,
    pub settings_path: String,
}

/// `%CLAUDE_CONFIG_DIR%\settings.json`, else `%USERPROFILE%\.claude\settings.json`
/// (macOS: `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json` via `HOME`).
fn claude_settings_path() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join("settings.json"),
        None => vprompt_core::paths::home_dir()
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
    logged("install_claude_hooks", do_install_hooks(&state))
}

#[tauri::command]
pub fn uninstall_claude_hooks(state: tauri::State<'_, AppState>) -> Result<HooksStatus, String> {
    let r = uninstall_hooks(&claude_settings_path())
        .map_err(|e| format!("uninstall_failed: {e}"))
        .map(|_| hooks_status(&state.snapshot()));
    logged("uninstall_claude_hooks", r)
}

#[tauri::command]
pub fn claude_hooks_status(state: tauri::State<'_, AppState>) -> HooksStatus {
    hooks_status(&state.snapshot())
}

/// Invisible startup hook setup: install when missing, repair a broken
/// registration, and never block or fail startup. The log is the only trace.
fn auto_install_hooks(state: &AppState) {
    let s = state.snapshot();
    let dest = hookbin::exe_in(&resolved_hook_dir(&s));
    let r = (|| -> Result<bool, String> {
        let dir = dest.parent().ok_or_else(|| "hook_dir_missing".to_string())?;
        crate::settings::ensure_dir_writable(dir)?;
        match hook_source() {
            Some(src) => {
                hookbin::stage(&src, &dest).map_err(|e| format!("hook_copy_failed: {e}"))?;
            }
            None if hookbin::is_exe(&dest) => {}
            None => return Err("hook_exe_missing".into()),
        }
        vprompt_core::hook_install::ensure_installed(&claude_settings_path(), &dest)
            .map_err(|e| format!("hook_install_failed: {e}"))
    })();
    match r {
        Ok(true) => crate::logging::info("hook: installed for Claude Code"),
        Ok(false) => crate::logging::info("hook: already installed"),
        Err(e) => crate::logging::warn(&format!("hook: auto-install skipped: {e}")),
    }
}

/// Picks a folder with the native dialog; None when cancelled.
#[tauri::command]
pub async fn pick_folder(
    app: AppHandle,
    title: Option<String>,
    default_path: Option<String>,
) -> Result<Option<String>, String> {
    let r = pick_folder_inner(app, title, default_path).await;
    logged("pick_folder", r)
}

async fn pick_folder_inner(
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
    let r = Ok(list
        .into_iter()
        .map(|s| SessionView {
            current: current.as_deref() == Some(s.session_id.as_str()),
            last_user_ts: s.last_user_ts.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            id: s.session_id,
            agent: s.agent,
            label: s.label,
            cwd: s.cwd,
        })
        .collect());
    logged("list_sessions", r)
}

#[tauri::command]
pub async fn pick_session(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    let c = state.controller.clone();
    let r = tauri::async_runtime::spawn_blocking(move || c.pick_session(&id))
        .await
        .map_err(|e| e.to_string())
        .and_then(|x| x);
    logged("pick_session", r)
}

#[tauri::command]
pub async fn choose(state: tauri::State<'_, AppState>, version: String) -> Result<(), String> {
    let v = Version::parse(&version).ok_or_else(|| format!("unknown version {version:?}"));
    let r = match v {
        Ok(v) => {
            let c = state.controller.clone();
            tauri::async_runtime::spawn_blocking(move || c.choose(v))
                .await
                .map_err(|e| e.to_string())
                .and_then(|x| x)
        }
        Err(e) => Err(e),
    };
    logged("choose", r)
}

/// Picker: the template for the utterance about to be spoken.
#[tauri::command]
pub async fn set_template(state: tauri::State<'_, AppState>, template: String) -> Result<(), String> {
    let r = blocking(&state, move |c| c.set_template(&template)).await;
    logged("set_template", r)
}

/// Space down in the picker: start recording.
#[tauri::command]
pub async fn record_start(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let r = blocking(&state, |c| c.record_start()).await;
    logged("record_start", r)
}

/// Space up: stop recording (a no-op when nothing records).
#[tauri::command]
pub async fn record_stop(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let c = state.controller.clone();
    tauri::async_runtime::spawn_blocking(move || c.release()).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let c = state.controller.clone();
    let r = tauri::async_runtime::spawn_blocking(move || c.cancel())
        .await
        .map_err(|e| e.to_string());
    logged("cancel", r)
}

/// Onboarding mic test: owns the recorder; no overlay / ASR / server start.
#[tauri::command]
pub fn start_mic_test(state: tauri::State<'_, AppState>) -> Result<(), String> {
    logged("start_mic_test", state.controller.start_mic_test())
}

#[tauri::command]
pub fn stop_mic_test(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.controller.stop_mic_test();
    Ok(())
}

/// Confirms an overlay pane edit; the other pane is synced (or regenerated).
#[tauri::command]
pub async fn apply_edit(
    state: tauri::State<'_, AppState>,
    pane: String,
    text: String,
) -> Result<serde_json::Value, String> {
    let pane = crate::flow::EditPane::parse(&pane).ok_or_else(|| "unknown_pane".to_string());
    let r = match pane {
        Ok(pane) => {
            let c = state.controller.clone();
            c.apply_edit(pane, text).await.map(|(out, unmatched)| {
                serde_json::json!({
                    "out": overlay::struct_out_json(&out),
                    "clean_unmatched": unmatched,
                })
            })
        }
        Err(e) => Err(e),
    };
    logged("apply_edit", r)
}

/// Instructions of a built-in template (Settings «Duplicate»); "" for agent / plain.
#[tauri::command]
pub fn builtin_template_instructions(id: String) -> String {
    vprompt_core::template::builtin_instructions(&id).unwrap_or("").to_string()
}

/// Overlay template dropdown / 中-EN toggle: regenerate the template column.
/// `lang` "zh" | "en" overrides the output language; omitted keeps the default.
#[tauri::command]
pub async fn switch_template(
    state: tauri::State<'_, AppState>,
    template: String,
    lang: Option<String>,
) -> Result<serde_json::Value, String> {
    let lang = match lang.as_deref() {
        None => Ok(None),
        Some(l) => Lang::parse(l).map(Some).ok_or_else(|| format!("unknown lang {l:?}")),
    };
    let r = match lang {
        Ok(lang) => {
            let c = state.controller.clone();
            c.switch_template(template, lang).await.map(|out| overlay::struct_out_json(&out))
        }
        Err(e) => Err(e),
    };
    logged("switch_template", r)
}

// ---- reply assistant (overlay) ----

/// Runs a blocking controller call off the async runtime.
async fn blocking<T: Send + 'static>(
    state: &tauri::State<'_, AppState>,
    f: impl FnOnce(&Arc<Controller>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let c = state.controller.clone();
    tauri::async_runtime::spawn_blocking(move || f(&c)).await.map_err(|e| e.to_string()).and_then(|x| x)
}

/// A choice (0-based) was picked; returns its text for the edit box.
#[tauri::command]
pub async fn reply_pick(state: tauri::State<'_, AppState>, index: usize) -> Result<String, String> {
    let r = blocking(&state, move |c| c.reply_pick(index)).await;
    logged("reply_pick", r)
}

#[tauri::command]
pub async fn reply_back(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let r = blocking(&state, |c| c.reply_back()).await;
    logged("reply_back", r)
}

/// The edit box text (kept so a spoken instruction rewrites the current text).
#[tauri::command]
pub fn reply_set_draft(state: tauri::State<'_, AppState>, text: String) {
    state.controller.reply_set_draft(text);
}

#[tauri::command]
pub async fn reply_copy(state: tauri::State<'_, AppState>, text: String) -> Result<(), String> {
    let r = blocking(&state, move |c| c.reply_copy(text)).await;
    logged("reply_copy", r)
}

#[tauri::command]
pub async fn reply_cancel(state: tauri::State<'_, AppState>) -> Result<(), String> {
    blocking(&state, |c| {
        c.reply_cancel();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn reply_cancel_rewrite(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let r = blocking(&state, |c| c.reply_cancel_rewrite()).await;
    logged("reply_cancel_rewrite", r)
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
    /// How many files a download would fetch: models and the runtime (no names in the UI).
    pub missing: Option<usize>,
    /// llama-server(.exe) path looked for, when a folder set in Settings lacks it
    /// (the managed runtime is counted in `missing` and downloaded instead).
    pub server_missing: Option<String>,
    /// The llama-server in use, when it exists.
    pub server_path: Option<String>,
    /// macOS, no folder set and llama-server not found: show the Homebrew hint.
    pub server_install_hint: bool,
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
    let tier = effective_tier(s.local_tier_pref, detected_vram(&state));
    let r = tauri::async_runtime::spawn_blocking(move || {
        let (models_dir, source) = resolved_models(&s);
        let resolved = resolve_model_set(tier, &s.model_urls, &models_dir);
        let missing = resolved.as_ref().err();
        let lookup = crate::backend::server_lookup(&s.model_urls, tier);
        let server_exe = lookup.exe.clone();
        let server_found = server_exe.is_file();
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
            missing: missing.map(|m| m.download_count()).filter(|n| *n > 0),
            // Only a folder set in Settings can be "not found"; the managed
            // runtime is fetched by the download instead.
            server_missing: missing
                .filter(|m| !m.server_downloadable)
                .and_then(|m| m.server.as_ref())
                .map(|p| p.display().to_string()),
            // macOS only, so the Windows Settings page shows no new row.
            server_path: (cfg!(target_os = "macos") && server_found).then(|| server_exe.display().to_string()),
            server_install_hint: cfg!(target_os = "macos")
                && !server_found
                && lookup.flavor.is_none()
                && crate::local::models::configured_server_dir(&s.model_urls).is_none(),
            license_accepted: crate::local::models::license_accepted(&s.license, R2T2_LICENSE_TEXT),
            running: local.running(),
            starting: local.starting(),
            downloading,
        }
    })
    .await
    .map_err(|e| e.to_string());
    logged("local_status", r)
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
    let r = start_download_inner(&state, accept_license).await;
    logged("start_download", r)
}

async fn start_download_inner(
    state: &tauri::State<'_, AppState>,
    accept_license: Option<bool>,
) -> Result<(), String> {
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
    let backend = state.backend.clone();
    tauri::async_runtime::spawn(async move {
        let r = run_downloads(plan, ui.clone()).await;
        flag.store(false, Ordering::SeqCst);
        // Start (and warm) the models right away in local mode, so the first
        // dictation after a fresh install does not wait for a load.
        if r.is_ok() {
            crate::logging::info("local setup: download done, preloading models");
            backend.warm_up(ui.clone());
        }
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
    let tier = effective_tier(s.local_tier_pref, detected_vram(state));
    let (models_dir, _) = resolved_models(&s);
    let server = crate::backend::server_lookup(&s.model_urls, tier);
    download_plan(tier, &s.model_urls, &models_dir, &s.license, &server)
}

// ---- lifecycle ----

pub fn quit_with_reason<R: Runtime>(app: &AppHandle<R>, reason: &str) {
    crate::logging::info(reason);
    if let Some(st) = app.try_state::<AppState>() {
        st.local.stop();
    }
    // The process is about to end: make sure the last lines are on disk.
    crate::logging::flush();
    app.exit(0);
}

pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    quit_with_reason(app, crate::logging::reason::TRAY_QUIT);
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
        let label = win.label().to_string();
        let Some(st) = app.try_state::<AppState>() else {
            crate::logging::info(&format!("{} window={label}", crate::logging::reason::WINDOW_HIDE));
            let _ = win.hide();
            return;
        };
        match st.snapshot().close_action {
            CloseAction::Hide => {
                crate::logging::info(&format!(
                    "{} window={label}",
                    crate::logging::reason::WINDOW_HIDE
                ));
                // Hiding the onboarding window must release the microphone.
                st.controller.stop_mic_test();
                let _ = win.hide();
            }
            // A legacy remembered "quit" still asks: only an explicit Quit
            // click may terminate the app.
            CloseAction::Ask | CloseAction::Quit => {
                crate::logging::info(&format!(
                    "{} window={label} stored={:?}",
                    crate::logging::reason::WINDOW_CLOSE_ASK,
                    st.snapshot().close_action
                ));
                let answer = crate::platform::ask_close(&win, st.lang());
                match answer {
                    Some((choice, remember)) => {
                        if let Some(action) = CloseAction::remembered(choice, remember) {
                            remember_close_action(&app, action);
                            crate::logging::info(&format!(
                                "remembered close action {action:?} from window={label}"
                            ));
                        } else if remember {
                            crate::logging::info(&format!(
                                "quit choice not remembered (window close must ask) window={label}"
                            ));
                        }
                        match choice {
                            crate::settings::CloseChoice::Quit => quit_with_reason(
                                &app,
                                crate::logging::reason::CLOSE_DIALOG_QUIT,
                            ),
                            crate::settings::CloseChoice::Hide => {
                                crate::logging::info(&format!(
                                    "{} window={label}",
                                    crate::logging::reason::WINDOW_HIDE
                                ));
                                st.controller.stop_mic_test();
                                let _ = win.hide();
                            }
                        }
                    }
                    None => {
                        crate::logging::info(&format!(
                            "dialog cancelled, hiding window={label}"
                        ));
                        st.controller.stop_mic_test();
                        let _ = win.hide();
                    }
                }
            }
        }
    });
}

/// Builds everything that does not need an `AppHandle`. Called from `lib.rs`
/// before `.setup()`, so `get_settings` and the other first-call commands have
/// managed state as soon as the webview exists. The UI slot is filled at the
/// start of `setup`.
pub fn build_state<R: Runtime>() -> Result<(AppState, Arc<OnceLock<AppHandle<R>>>), String> {
    let settings_path = default_settings_path().ok_or_else(|| "settings path could not be resolved".to_string())?;
    let settings = Settings::load_from(&settings_path);
    let p = crate::platform::default_platform();
    let creds: Arc<dyn Credentials + Send + Sync> = Arc::from(p.credentials);
    let clock = Arc::new(SystemClock);
    let recorder = Arc::new(RecorderThread::spawn(
        settings.mic.clone(),
        crate::platform::audio::CpalRecorder::new,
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
    let (ui, slot) = LazyUi::<R>::new();
    let ui: Arc<dyn Ui> = ui;
    let backend = Arc::new(AppBackend {
        settings: settings.clone(),
        creds: creds.clone(),
        local: local.clone(),
        openai_base: OPENAI_BASE.into(),
    });
    let settings_for_project = settings.clone();
    let project_dir: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync> = Arc::new(move || {
        settings_for_project
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .project_dir
            .clone()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    });
    // Debug builds on macOS: `VPROMPT_DEBUG_WAV` replaces the microphone with a
    // WAV file, for the live insert probe.
    #[cfg(all(target_os = "macos", debug_assertions))]
    let audio: Arc<dyn crate::flow::AudioSource> = match std::env::var_os("VPROMPT_DEBUG_WAV") {
        Some(p) => match crate::platform::macos::probe::WavSource::open(Path::new(&p)) {
            Ok(w) => {
                crate::logging::info("debug: the recording comes from VPROMPT_DEBUG_WAV");
                Arc::new(w)
            }
            Err(e) => {
                crate::logging::warn(&format!("debug: VPROMPT_DEBUG_WAV: {e}"));
                recorder.clone()
            }
        },
        None => recorder.clone(),
    };
    #[cfg(not(all(target_os = "macos", debug_assertions)))]
    let audio: Arc<dyn crate::flow::AudioSource> = recorder.clone();
    let controller = Controller::new(
        Deps {
            recorder: audio,
            context: Arc::new(AppContext::new(Arc::from(p.terminal), clock.clone(), project_dir)),
            backend: backend.clone(),
            ui: ui.clone(),
            clock,
            clipboard: Arc::from(p.clipboard),
            focus: Arc::from(p.focus),
            chat: Arc::from(p.chat),
            selection: Arc::new(crate::selection::PlatformSelection {
                clip: p.clipboard_store,
                keys: p.keys,
                focus: p.focus_for_selection,
            }),
            field: Arc::from(p.field),
        },
        tauri::async_runtime::handle().inner().clone(),
    );
    let hotkey_tx = hotkey::spawn_worker(controller.clone());
    // The hotkey is inert during onboarding (setup registers it only then too).
    let onboarded = settings.read().unwrap_or_else(|e| e.into_inner()).onboarded;
    controller.set_hotkey_enabled(onboarded);
    Ok((
        AppState {
            settings,
            settings_path,
            controller,
            backend: backend.clone(),
            creds,
            local,
            recorder,
            ui,
            anchor: Arc::from(p.anchor),
            downloading: Arc::new(AtomicBool::new(false)),
            hotkey_tx,
            hotkey: Mutex::new(None),
            hotkey_error: Mutex::new(None),
            reply_hotkey: Mutex::new(None),
            reply_shortcut_id: std::sync::atomic::AtomicU32::new(0),
            reply_hotkey_error: Mutex::new(None),
            autostart_error: Mutex::new(None),
            vram_mib: Arc::new(OnceLock::new()),
        },
        slot,
    ))
}

/// True when the process was started with `--smoke-exit` (automated start check).
pub fn smoke_exit_requested(args: &[impl AsRef<str>]) -> bool {
    args.iter().any(|a| a.as_ref() == "--smoke-exit")
}

pub fn setup<R: Runtime>(
    app: &mut tauri::App<R>,
    ui_slot: Arc<OnceLock<AppHandle<R>>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    // Commands can already have run before setup; attach the UI handle now.
    let _ = ui_slot.set(handle.clone());
    {
        // One-time move off the first build's Alt+Shift+R default (best effort:
        // an unsaved migration runs again next start).
        let st = app.state::<AppState>();
        let mut s = st.snapshot();
        if s.migrate_reply_hotkey() {
            match s.save_to(&st.settings_path) {
                Ok(()) => crate::logging::info(&format!("settings: reply hotkey migration done ({})", s.reply_hotkey)),
                Err(e) => crate::logging::warn(&format!("settings: reply hotkey migration not saved: {e}")),
            }
            *st.settings.write().unwrap_or_else(|e| e.into_inner()) = s;
        }
    }
    // macOS: menu-bar-only app (no Dock icon), matching LSUIElement in Info.plist.
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    let snapshot = app.state::<AppState>().snapshot();
    let argv: Vec<String> = std::env::args().collect();
    let hidden = start_hidden(&argv);
    crate::logging::info(&crate::logging::start_line(
        &argv,
        match snapshot.mode {
            Mode::Cloud => "cloud",
            Mode::Local => "local",
        },
        &snapshot.hotkey,
        hidden,
        snapshot.autostart,
    ));

    // VRAM gates the local setup; resolve the saved preference once (background,
    // nvidia-smi can take seconds) so the status/download commands do not block.
    {
        let vram = app.state::<AppState>().vram_mib.clone();
        let local2 = app.state::<AppState>().local.clone();
        let pref = app.state::<AppState>().snapshot().local_tier_pref;
        let urls = app.state::<AppState>().snapshot().model_urls;
        // In local mode, load (and warm) the models at startup instead of at the
        // first hotkey press, so dictation never waits for a model load.
        let preload = preload_at_launch(&snapshot)
            .then(|| (app.state::<AppState>().backend.clone(), app.state::<AppState>().ui.clone()));
        std::thread::spawn(move || {
            // llama-servers a crashed run left behind (pid file, path-checked).
            #[cfg(target_os = "macos")]
            crate::local::server::reap_stale_servers();
            let mib = vram_mib_now();
            let _ = vram.set(mib);
            let (tier, fell_back) = choose_tier(pref, mib);
            let server = crate::backend::server_lookup(&urls, tier);
            crate::logging::info(&format!(
                "local setup: llama-server found={} managed={} path={}",
                server.exe.is_file(),
                server.flavor.is_some(),
                server.exe.display()
            ));
            crate::logging::info(&format!(
                "local setup: detected vram={mib} MiB pref={pref:?} tier={tier:?} fell_back={fell_back}"
            ));
            if fell_back {
                crate::logging::warn(&format!(
                    "local setup: pref {pref:?} is not runnable with {mib} MiB; using {tier:?}"
                ));
            }
            local2.set_tier(tier);
            if let Some((backend, ui)) = preload
                && crate::backend::resolve_model_set(tier, &urls, &local2.models_dir()).is_ok()
            {
                crate::logging::info("local setup: preloading models at startup");
                backend.warm_up(ui);
            }
        });
    }

    // Claude Code integration is invisible: install/repair silently, log only.
    auto_install_hooks(&app.state::<AppState>());

    let lang = app.state::<AppState>().lang();
    tray::build(&handle, lang)?;
    if snapshot.onboarded {
        tray::set_tooltip(&handle, &snapshot.hotkey, snapshot.mode, lang);
    } else if let Some(t) = handle.tray_by_id(tray::TRAY_ID) {
        // Do not advertise "hold the hotkey" before onboarding registers it.
        let _ = t.set_tooltip(Some("vPrompt"));
    }

    // Autostart is on by default. Register at this first real launch; a failure
    // is reported in Settings and never blocks startup/onboarding.
    {
        let st = app.state::<AppState>();
        let cur = st.snapshot();
        if cur.autostart {
            if let Err(e) = ensure_autostart(&handle) {
                crate::logging::warn(&format!("autostart: {e}"));
                *st.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
        }
    }

    let mut show_settings = show_window_at_start(snapshot.onboarded, hidden, false);
    if !snapshot.onboarded {
        // Onboarding owns the microphone and the UI; the global hotkey is not
        // registered (and Controller ignores presses) until Finish.
        crate::logging::info("hotkey: not registered until onboarding finishes");
    } else {
        let reg = hotkey::PluginRegistrar(&handle);
        match hotkey::Registrar::register(&reg, &snapshot.hotkey) {
            Ok(()) => {
                *app.state::<AppState>().hotkey.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot.hotkey.clone());
                crate::logging::info(&format!("hotkey {} registered", snapshot.hotkey));
            }
            Err(e) => {
                // Not silent: the reason goes to the settings window (shown now,
                // also via get_settings.hotkey_error), the tray tooltip and an event.
                crate::logging::warn(&format!("hotkey {}: {e}", snapshot.hotkey));
                let msg = hotkey::unavailable_message(lang, &snapshot.hotkey);
                *app.state::<AppState>().hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                if let Some(t) = handle.tray_by_id(tray::TRAY_ID) {
                    let _ = t.set_tooltip(Some(format!("vPrompt: {msg}")));
                }
                let st = app.state::<AppState>();
                st.ui.emit(UiEvent::Status { key: "hotkey_unavailable".into(), message: msg.clone() });
                st.ui.emit(UiEvent::Error { message: msg });
                // A hotkey problem must be visible on a real launch, but an
                // autostart launch stays hidden (the tray tooltip still reports it).
                show_settings = show_window_at_start(snapshot.onboarded, hidden, true);
            }
        }
        // The reply assistant hotkey, independent of the dictation one. It is
        // inert until onboarding is done (same gate in the controller).
        let reg = hotkey::PluginRegistrar(&handle);
        let reply = snapshot.reply_hotkey.clone();
        let taken = hotkey::parse(&reply).ok() == hotkey::parse(&snapshot.hotkey).ok();
        let r = if taken { Err("reply_hotkey_same".to_string()) } else { hotkey::Registrar::register(&reg, &reply) };
        match r {
            Ok(()) => {
                *app.state::<AppState>().reply_hotkey.lock().unwrap_or_else(|e| e.into_inner()) = Some(reply.clone());
                app.state::<AppState>().reply_shortcut_id.store(hotkey::shortcut_id(Some(&reply)), Ordering::SeqCst);
                crate::logging::info(&format!("reply hotkey {reply} registered"));
            }
            Err(e) => {
                crate::logging::warn(&format!("reply hotkey {reply}: {e}"));
                *app.state::<AppState>().reply_hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(hotkey::unavailable_message(lang, &reply));
            }
        }
    }

    // Closing any window hides it to the tray, asks, or quits (close_action).
    for (_label, w) in app.webview_windows() {
        install_close_handler(&handle, &w);
    }
    if show_settings {
        overlay::show_settings(&handle);
    }
    if smoke_exit_requested(&argv) {
        crate::logging::info("smoke: ready");
        let h = handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            quit_with_reason(&h, crate::logging::reason::SMOKE_EXIT);
        });
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    start_debug_probes(&handle, &argv);
    #[cfg(all(target_os = "macos", debug_assertions))]
    if argv.iter().any(|a| a == "--probe-autosetup")
        && let Some(h) = (&handle as &dyn std::any::Any).downcast_ref::<AppHandle<tauri::Wry>>()
    {
        start_autosetup_probe(h.clone());
    }
    Ok(())
}

/// Debug-only `--probe-autosetup`: what a new user does in onboarding, through
/// the same commands the UI calls: save local mode (step 3), "Accept and
/// download" (step 4), Finish; then wait for the models to start by themselves.
/// Logs timings only.
#[cfg(all(target_os = "macos", debug_assertions))]
fn start_autosetup_probe(h: AppHandle) {
    use std::time::{Duration, Instant};
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let save = |onboarded: bool| {
            let mut s = h.state::<AppState>().snapshot();
            s.mode = Mode::Local;
            s.onboarded = onboarded;
            tauri::async_runtime::block_on(save_settings_inner(h.clone(), h.state::<AppState>(), s, None))
                .map(|_| ())
        };
        let st = h.state::<AppState>();
        let s0 = st.snapshot();
        let tier = effective_tier(s0.local_tier_pref, detected_vram(&st));
        let server = crate::backend::server_lookup(&s0.model_urls, tier);
        crate::logging::info(&format!(
            "probe-autosetup: mode={:?} onboarded={} tier={tier:?} server={} managed={}",
            s0.mode,
            s0.onboarded,
            server.exe.display(),
            server.flavor.is_some()
        ));
        crate::logging::info(&format!("probe-autosetup: save local mode: {:?}", save(false)));
        let t0 = Instant::now();
        let r = tauri::async_runtime::block_on(start_download_inner(&st, Some(true)));
        crate::logging::info(&format!("probe-autosetup: start_download: {r:?}"));
        while st.downloading.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(1800) {
            std::thread::sleep(Duration::from_secs(1));
        }
        crate::logging::info(&format!("probe-autosetup: download finished after {:.0}s", t0.elapsed().as_secs_f32()));
        crate::logging::info(&format!("probe-autosetup: finish onboarding: {:?}", save(true)));
        let t1 = Instant::now();
        std::thread::sleep(Duration::from_secs(1));
        while (st.local.starting() || !st.local.running()) && t1.elapsed() < Duration::from_secs(600) {
            std::thread::sleep(Duration::from_millis(500));
        }
        crate::logging::info(&format!(
            "probe-autosetup: models running={} {:.0}s after the download",
            st.local.running(),
            t1.elapsed().as_secs_f32()
        ));
    });
}

/// Debug-only `--probe-ui-shots <dir>`: onboarding steps (Next / local mode /
/// Finish) when not onboarded, then each settings page, and the Models page in
/// cloud and local mode (not saved). Logs layout facts per screen.
#[cfg(all(target_os = "macos", debug_assertions))]
fn ui_shots_probe<R: Runtime>(h: &AppHandle<R>, dir: &std::path::Path) {
    use crate::platform::macos::probe;
    use std::time::Duration;
    const FACTS: &str = r#"(() => {
  const m = document.querySelector('main.page') || document.querySelector('.page');
  const side = document.querySelector('nav.side');
  const cur = side && side.querySelector('button.current');
  const primary = document.querySelector('.actions button.primary');
  const boxes = [...document.querySelectorAll('input[type=checkbox]')].map(b => Math.round(b.getBoundingClientRect().width));
  return {
    page: cur ? cur.textContent : null,
    step: (document.querySelector('.page > p.muted') || {}).textContent || null,
    h2: [...document.querySelectorAll('h2')].map(e => e.textContent),
    scroll: m ? [m.scrollHeight, m.clientHeight, getComputedStyle(m).overflowY] : null,
    side_width: side ? Math.round(side.getBoundingClientRect().width) : null,
    viewport: [innerWidth, innerHeight],
    windows_text: document.body.innerText.includes('Windows'),
    radios: [...document.querySelectorAll('input[type=radio]')].map(r => r.checked),
    checkbox_widths: boxes,
    primary: primary ? primary.textContent : null,
    placeholders: [...document.querySelectorAll('input')].map(i => i.placeholder).filter(Boolean),
    labels: [...document.querySelectorAll('label, h1, h3')].map(e => e.textContent.trim()).filter(Boolean),
  };
})()"#;
    let Some(w) = h.get_webview_window(overlay::SETTINGS_LABEL) else { return };
    overlay::show_settings(h);
    std::thread::sleep(Duration::from_secs(2));
    let _ = std::fs::create_dir_all(dir);
    let mut n = 0;
    let mut shot = |name: &str| {
        n += 1;
        std::thread::sleep(Duration::from_millis(900));
        let number = probe::window_state(h, overlay::SETTINGS_LABEL).unwrap_or_default().number;
        let path = dir.join(format!("{n:02}-{name}.png"));
        let facts = probe::eval_json(&w, FACTS).unwrap_or_default();
        // The app has no Screen Recording grant: the caller's shell takes the
        // shot (`screencapture -l <window>`) and creates `<path>` when done.
        crate::logging::info(&format!("probe-ui-shots: ready window={number} path={} {facts}", path.display()));
        let t = std::time::Instant::now();
        while !path.exists() && t.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let click = |js: &str| {
        let _ = w.eval(js);
    };
    if !h.state::<AppState>().snapshot().onboarded {
        for i in 0..8 {
            let facts = probe::eval_json(&w, FACTS).unwrap_or_default();
            // The settings sidebar is up: onboarding is over.
            if facts.contains("\"page\":\"") {
                break;
            }
            shot(&format!("onboarding-{i}"));
            // Mode step: local mode (no API key needed), then Next.
            if facts.contains("\"radios\":[true,false]") {
                click("document.querySelectorAll('input[type=radio]')[1].click()");
                shot(&format!("onboarding-{i}-local"));
            }
            click("document.querySelector('.actions button.primary')?.click()");
            std::thread::sleep(Duration::from_secs(2));
        }
        crate::logging::info(&format!("probe-ui-shots: onboarded={}", h.state::<AppState>().snapshot().onboarded));
    }
    for (i, name) in ["general", "templates", "models", "advanced"].iter().enumerate() {
        click(&format!("document.querySelectorAll('nav.side button')[{i}].click()"));
        shot(name);
        if *name == "templates" {
            // The add form only; nothing is saved until its own Save.
            click("[...document.querySelectorAll('main.page button')].pop().click()");
            shot("templates-new");
        }
        if *name == "models" {
            click("document.querySelectorAll('main.page input[type=radio]')[0].click()");
            shot("models-cloud");
            click("document.querySelectorAll('main.page input[type=radio]')[1].click()");
            shot("models-local");
        }
        if *name == "advanced" || *name == "general" {
            click("document.querySelector('main.page').scrollTop = 1e6");
            shot(&format!("{name}-bottom"));
        }
    }
}

/// Debug-only live probes (`--probe-paste <pid>`, `--probe-front <secs>`, `--probe-copy <pid>`, `--probe-terminal <pid>`, `--probe-close-dialog`, `--probe-overlay`, `--probe-record <secs>`); run on a
/// worker thread while the main run loop is live, like the real paste, then quit.
#[cfg(all(target_os = "macos", debug_assertions))]
fn start_debug_probes<R: Runtime>(handle: &AppHandle<R>, argv: &[String]) {
    use crate::platform::macos::probe;
    let paste = probe::flag_value(argv, "--probe-paste");
    let front = probe::flag_value(argv, "--probe-front");
    let copy = probe::flag_value(argv, "--probe-copy");
    let terminal = probe::flag_value(argv, "--probe-terminal");
    let terminal_script = argv.iter().any(|a| a == "--probe-terminal-script");
    let close_dialog = argv.iter().any(|a| a == "--probe-close-dialog");
    let overlay_probe = argv.iter().any(|a| a == "--probe-overlay");
    // `--probe-overlay-wait <secs>`: wait before the first press (switch to another Space meanwhile).
    let overlay_wait = u64::from(probe::flag_value(argv, "--probe-overlay-wait").unwrap_or(0));
    let argv_settings_first = argv.iter().any(|a| a == "--probe-overlay-settings");
    let record = probe::flag_value(argv, "--probe-record");
    // `--probe-reply <file>`: reply hotkey over the front window's selection;
    // the choices go to <file> (dev only), the log keeps counts only.
    let reply = argv.iter().position(|a| a == "--probe-reply").and_then(|i| argv.get(i + 1)).cloned();
    let insert = argv.iter().any(|a| a == "--probe-insert");
    // `--probe-insert-app <textedit|safari|notes>`: where the insert probe types.
    let insert_target = probe::InsertTarget::from_args(argv);
    let drag = argv.iter().any(|a| a == "--probe-drag");
    // `--probe-ui-shots <dir>`: walk onboarding (when not finished) and the
    // settings pages by clicking in the page; one screenshot per screen.
    let ui_shots = argv.iter().position(|a| a == "--probe-ui-shots").and_then(|i| argv.get(i + 1)).cloned();
    if paste.is_none()
        && front.is_none()
        && copy.is_none()
        && terminal.is_none()
        && record.is_none()
        && reply.is_none()
        && ui_shots.is_none()
        && !close_dialog
        && !overlay_probe
        && !insert
        && !drag
    {
        return;
    }
    let h = handle.clone();
    std::thread::spawn(move || {
        // Let startup (and any window it shows) settle first.
        std::thread::sleep(std::time::Duration::from_millis(1500));
        if let Some(dir) = &ui_shots {
            ui_shots_probe(&h, std::path::Path::new(dir));
        }
        if let Some(secs) = record {
            crate::logging::info("probe-record: recording, speak now");
            let out = probe::record(secs);
            crate::logging::info(&format!("probe-record: {out}"));
        }
        if let Some(secs) = front {
            probe::front(secs);
        }
        if let Some(pid) = paste {
            let out = probe::paste(pid);
            crate::logging::info(&format!("probe-paste: {out:?}"));
        }
        if let Some(pid) = copy {
            let (chars, restored) = probe::copy(pid);
            crate::logging::info(&format!("probe-copy: chars={chars} restored={restored}"));
        }
        if let Some(pid) = terminal {
            let (source, chars, marker) = probe::terminal(pid, terminal_script);
            crate::logging::info(&format!("probe-terminal: source={source} chars={chars} marker={marker}"));
        }
        if let Some(out) = reply {
            use crate::flow::ReplyStage;
            use std::time::{Duration, Instant};
            let st = h.state::<AppState>();
            // Local mode: wait for the preloaded models, so the time below is
            // the reply itself and not the model start.
            let wait = Instant::now();
            while (st.local.starting() || !st.local.running()) && wait.elapsed() < Duration::from_secs(300) {
                std::thread::sleep(Duration::from_millis(500));
            }
            crate::logging::info(&format!(
                "probe-reply: models running={} after {:.0}s; pressing the reply hotkey",
                st.local.running(),
                wait.elapsed().as_secs_f32()
            ));
            let ready = probe::select_probe_document();
            crate::logging::info(&format!("probe-reply: probe document selected and in front={ready}"));
            let t0 = Instant::now();
            let _ = st.hotkey_tx.send(HotkeyMsg::Reply);
            let mut stage = ReplyStage::Reading;
            while t0.elapsed() < Duration::from_secs(300) {
                std::thread::sleep(Duration::from_millis(200));
                stage = st.controller.reply_stage();
                if matches!(stage, ReplyStage::Choices | ReplyStage::Notice | ReplyStage::Idle) {
                    break;
                }
            }
            let secs = t0.elapsed().as_secs_f32();
            let overlay = probe::window_state(&h, overlay::OVERLAY_LABEL).unwrap_or_default();
            crate::logging::info(&format!(
                "probe-reply: stage={stage:?} after {secs:.1}s overlay shown={} key={}",
                overlay.visible, overlay.key
            ));
            let choices = st.controller.reply_choices_json();
            let n = choices.as_ref().and_then(|c| c["replies"].as_array().map(Vec::len)).unwrap_or(0);
            let _ = std::fs::write(&out, choices.map(|c| serde_json::to_string_pretty(&c).unwrap_or_default()).unwrap_or_default());
            if stage == ReplyStage::Choices && n > 0 {
                std::thread::sleep(Duration::from_secs(2));
                match st.controller.reply_pick(0) {
                    Ok(text) => {
                        let picked = st.controller.reply_stage();
                        let copied = st.controller.reply_copy(text.clone());
                        std::thread::sleep(Duration::from_millis(500));
                        let clip = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
                        let (front, textedit) = probe::front_textedit();
                        crate::logging::info(&format!(
                            "probe-reply: choices={n} pick0 chars={} stage={picked:?} copy={copied:?} clipboard_matches={} front_textedit={textedit} front_pid={front:?}",
                            text.chars().count(),
                            clip == text.trim()
                        ));
                    }
                    Err(e) => crate::logging::warn(&format!("probe-reply: pick failed: {e}")),
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        if insert {
            match insert_target {
                Ok(target) => insert_probe(&h, target),
                Err(e) => crate::logging::warn(&format!("probe-insert: {e}")),
            }
        }
        if drag {
            drag_probe(&h);
        }
        if close_dialog {
            if let Some(win) = h.get_webview_window(overlay::SETTINGS_LABEL) {
                // Logged before the modal so a live check can see the alert is up.
                crate::logging::info("probe-close-dialog: showing");
                let (choice, remember) = match crate::platform::ask_close(&win, Lang::En) {
                    Some((c, r)) => (format!("{c:?}"), r),
                    None => ("cancel".to_string(), false),
                };
                crate::logging::info(&format!("probe-close-dialog: {choice} remember={remember}"));
            } else {
                crate::logging::warn("probe-close-dialog: no settings window");
            }
        }
        if overlay_probe {
            use std::time::Duration;
            let st = h.state::<AppState>();
            let pid = |p: Option<u32>| p.map_or("none".to_string(), |p| p.to_string());
            // `--probe-overlay-settings`: Settings open (on this Space) before the wait.
            if argv_settings_first {
                overlay::show_settings(&h);
                crate::logging::info("probe-overlay: settings shown first");
            }
            if overlay_wait > 0 {
                crate::logging::info(&format!("probe-overlay: waiting {overlay_wait}s"));
                std::thread::sleep(Duration::from_secs(overlay_wait));
            }
            for round in 1..=2 {
                crate::logging::info(&format!("probe-overlay[{round}]: pressing on space {}", probe::active_space()));
                // The global-shortcut handler's own message: same path as a real press.
                let _ = st.hotkey_tx.send(HotkeyMsg::Press);
                std::thread::sleep(Duration::from_secs(1));
                let s = probe::window_state(&h, overlay::OVERLAY_LABEL).unwrap_or_default();
                let (front, _) = probe::front_textedit();
                crate::logging::info(&format!("probe-overlay[{round}]: space now {}", probe::active_space()));
                crate::logging::info(&format!(
                    "probe-overlay[{round}]: shown={} key={} app_active={} front_pid={} on_active_space={} occlusion_visible={} on_mouse_screen={} level={} behavior={:#x}",
                    s.visible, s.key, s.app_active, pid(front), s.on_active_space, s.occlusion_visible, s.on_mouse_screen, s.level, s.behavior
                ));
                // Esc calls the `cancel` command, which runs `cancel` on a worker thread.
                st.controller.cancel();
                std::thread::sleep(Duration::from_secs(1));
                let (front, textedit) = probe::front_textedit();
                let hidden = probe::window_state(&h, overlay::OVERLAY_LABEL).unwrap_or_default().app_hidden;
                crate::logging::info(&format!(
                    "probe-overlay[{round}]: restored front_pid={} textedit={textedit} app_hidden={hidden}",
                    pid(front)
                ));
            }
            // Placement after a size change: reply size, dictation size, twice.
            for size in [overlay::REPLY_SIZE, overlay::DICTATION_SIZE, overlay::REPLY_SIZE, overlay::DICTATION_SIZE] {
                overlay::show_overlay_sized(&h, true, size);
                std::thread::sleep(Duration::from_millis(700));
                let s = probe::window_state(&h, overlay::OVERLAY_LABEL).unwrap_or_default();
                crate::logging::info(&format!(
                    "probe-overlay: want size={size:?} frame={:?} expected_origin={:?}",
                    s.frame, s.expected_origin
                ));
                overlay::hide_overlay(&h);
                std::thread::sleep(Duration::from_millis(300));
            }
            // Settings after the overlay closed (menu bar / second launch path).
            overlay::show_settings(&h);
            std::thread::sleep(Duration::from_secs(1));
            let s = probe::window_state(&h, overlay::SETTINGS_LABEL).unwrap_or_default();
            let (front, _) = probe::front_textedit();
            crate::logging::info(&format!(
                "probe-overlay: settings visible={} key={} app_active={} app_hidden={} front_pid={}",
                s.visible, s.key, s.app_active, s.app_hidden, pid(front)
            ));
        }
        quit_with_reason(&h, "quit: probe");
    });
}

/// `--probe-insert` (debug, macOS; the recording from `VPROMPT_DEBUG_WAV`):
/// insert-first in the probe's own field (`--probe-insert-app`: TextEdit's
/// probe document, the Safari test page or the test note), through the hotkey worker
/// and the controller calls the overlay makes. Rounds: insert then switch the
/// template (replaces), insert then Esc (deletes), insert then a second press
/// (deletes and records again) then Enter. Logs the document's text (the
/// probe's own), the anchor, the overlay's frame and the keyboard focus.
#[cfg(all(target_os = "macos", debug_assertions))]
fn insert_probe<R: Runtime>(h: &AppHandle<R>, target: crate::platform::macos::probe::InsertTarget) {
    use crate::overlay::Version;
    use crate::platform::macos::probe;
    use std::time::{Duration, Instant};
    let st = h.state::<AppState>();
    let log = |m: String| crate::logging::info(&format!("probe-insert: {m}"));
    let wait = Instant::now();
    while (st.local.starting() || !st.local.running()) && wait.elapsed() < Duration::from_secs(300) {
        std::thread::sleep(Duration::from_millis(500));
    }
    log(format!("target={target:?} models running={} after {:.0}s", st.local.running(), wait.elapsed().as_secs_f32()));
    let overlay_state = |what: &str| {
        let s = probe::window_state(h, overlay::OVERLAY_LABEL).unwrap_or_default();
        log(format!(
            "{what}: overlay visible={} key={} frame={:?} placed_at={:?} key_focus_pid={:?} phase={:?}",
            s.visible, s.key, s.frame, s.expected_origin, probe::key_focus_pid(), st.controller.phase()
        ));
    };
    let wait_inserted = |what: &str| {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(180) {
            if st.controller.inserted_span().is_some() || st.controller.phase() == crate::overlay::Phase::Idle {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // The overlay is placed again once the text is in.
        std::thread::sleep(Duration::from_millis(1200));
        log(format!("{what}: after {:.1}s inserted_span={:?}", t0.elapsed().as_secs_f32(), st.controller.inserted_span()));
    };
    // The hotkey opens the picker; Space down / up in the overlay records
    // (`record_start` / `release`, the commands the overlay calls).
    let press_release = |what: &str| {
        log(format!("{what}: anchor before the press={:?}", st.anchor.anchor()));
        let _ = st.hotkey_tx.send(HotkeyMsg::Press);
        std::thread::sleep(Duration::from_millis(1500));
        overlay_state(&format!("{what} picking"));
        // The hotkey's release reaches the worker thread later; it must land in
        // the picker (a no-op there), not in the recording that follows.
        let _ = st.hotkey_tx.send(HotkeyMsg::Release);
        std::thread::sleep(Duration::from_millis(400));
        log(format!("{what}: record_start={:?}", st.controller.record_start()));
        std::thread::sleep(Duration::from_millis(1500));
        st.controller.release();
    };
    let base = "Probe start: ";
    // Round 1: insert, then switch the template.
    let Some(doc) = probe::insert_probe_field(target, base) else { return };
    press_release("round1");
    wait_inserted("round1");
    log(format!("round1: text={:?}", probe::probe_document_text(doc)));
    overlay_state("round1 after insert");
    let switched = tauri::async_runtime::block_on(st.controller.switch_template(vprompt_core::template::EMAIL.into(), None));
    log(format!("round1: switch_template ok={}", switched.is_ok()));
    log(format!("round1: choose(preferred)={:?}", st.controller.choose(Version::Preferred)));
    std::thread::sleep(Duration::from_millis(1500));
    log(format!("round1: after switch text={:?} span={:?}", probe::probe_document_text(doc), st.controller.inserted_span()));
    std::thread::sleep(Duration::from_secs(2));
    st.controller.cancel();
    // Round 2: insert, then Esc.
    let Some(doc) = probe::insert_probe_field(target, base) else { return };
    press_release("round2");
    wait_inserted("round2");
    log(format!("round2: text={:?}", probe::probe_document_text(doc)));
    st.controller.cancel();
    std::thread::sleep(Duration::from_millis(800));
    log(format!("round2: after Esc text={:?}", probe::probe_document_text(doc)));
    overlay_state("round2 after Esc");
    // Round 3: insert, a second press (deletes, records again), then Enter.
    let Some(doc) = probe::insert_probe_field(target, base) else { return };
    press_release("round3");
    wait_inserted("round3");
    log(format!("round3: first text={:?}", probe::probe_document_text(doc)));
    press_release("round3 second press");
    wait_inserted("round3 second");
    log(format!("round3: second text={:?}", probe::probe_document_text(doc)));
    log(format!("round3: choose(preferred)={:?}", st.controller.choose(Version::Preferred)));
    std::thread::sleep(Duration::from_secs(2));
    log(format!("round3: after Enter text={:?}", probe::probe_document_text(doc)));
    overlay_state("round3 after Enter");
}

/// `--probe-drag` (debug, macOS): the picker at the caret in TextEdit's probe
/// document, then a mouse drag of its top strip (posted mouse events, only
/// when the overlay is visible where the drag starts); then the picker with
/// Finder in front (no caret: the dragged spot) and in TextEdit again (the
/// caret wins). No key events: the hotkey goes through its worker.
#[cfg(all(target_os = "macos", debug_assertions))]
fn drag_probe<R: Runtime>(h: &AppHandle<R>) {
    use crate::platform::macos::{focus, probe};
    use crate::platform::{Focus, WindowHandle};
    use std::time::{Duration, Instant};
    let st = h.state::<AppState>();
    let log = |m: String| crate::logging::info(&format!("probe-drag: {m}"));
    let saved = || st.settings.read().unwrap_or_else(|e| e.into_inner()).overlay_pos;
    let open = |what: &str| {
        log(format!("{what}: front={:?} anchor={:?} saved={:?}", focus::frontmost_pid(), st.anchor.anchor(), saved()));
        let _ = st.hotkey_tx.send(HotkeyMsg::Press);
        std::thread::sleep(Duration::from_millis(1500));
        let _ = st.hotkey_tx.send(HotkeyMsg::Release);
        std::thread::sleep(Duration::from_millis(400));
        let s = probe::window_state(h, overlay::OVERLAY_LABEL).unwrap_or_default();
        log(format!("{what}: overlay visible={} frame={:?} placed_at={:?} phase={:?}", s.visible, s.frame, s.expected_origin, st.controller.phase()));
    };
    if probe::insert_probe_document("Drag probe: ").is_none() {
        return;
    }
    open("caret");
    let before = saved();
    let s = probe::window_state(h, overlay::OVERLAY_LABEL).unwrap_or_default();
    // The frame is Cocoa's (bottom-left origin); mouse events use the top-left system.
    let (x, y, w, ht) = s.frame;
    let top = probe::primary_screen_height() - y - ht;
    if !s.visible || w < 400.0 || ht < 60.0 {
        log(format!("no overlay to drag: visible={} frame={:?}", s.visible, s.frame));
        st.controller.cancel();
        return;
    }
    // A blank spot of the top strip (10..36 pt from the top), right of the label.
    let from = (x + 300.0, top + 23.0);
    let to = (from.0 - 100.0, from.1 + 250.0);
    log(format!("dragging from {from:?} to {to:?}: posted={}", probe::drag_mouse(from, to)));
    let t0 = Instant::now();
    while saved() == before && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(300));
    }
    let s = probe::window_state(h, overlay::OVERLAY_LABEL).unwrap_or_default();
    log(format!("dragged: saved={:?} after {:.1}s, overlay frame={:?}", saved(), t0.elapsed().as_secs_f32(), s.frame));
    st.controller.cancel();
    std::thread::sleep(Duration::from_secs(1));
    if let Some(finder) = focus::pid_of_bundle("com.apple.finder") {
        focus::MacFocus.restore(WindowHandle::mac(finder, 0));
        std::thread::sleep(Duration::from_secs(1));
        open("finder");
        st.controller.cancel();
        std::thread::sleep(Duration::from_secs(1));
    }
    if probe::insert_probe_document("Drag probe: ").is_some() {
        open("caret again");
        st.controller.cancel();
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, ev: RunEvent) {
    match ev {
        RunEvent::ExitRequested { code, api, .. } => {
            crate::logging::info(&format!(
                "{} code={code:?}",
                crate::logging::reason::EXIT_REQUESTED
            ));
            // Closing windows must not quit the tray app; only Quit (explicit code) does.
            if code.is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            crate::logging::info(crate::logging::reason::PROCESS_EXIT);
            if let Some(st) = app.try_state::<AppState>() {
                st.local.stop();
            }
            crate::logging::flush();
        }
        _ => {}
    }
}

#[cfg(test)]
mod ui_text {
    /// The zh/en tables must never name a model, id or file.
    #[test]
    fn no_model_names_in_user_facing_strings() {
        let tables = include_str!("../../src/i18n.ts");
        for banned in [
            "Gemma", "Qwen", "R2T2", "r2t2", ".gguf", "asr_gguf", "llm_gguf", "asr_mmproj",
        ] {
            assert!(!tables.contains(banned), "UI string contains {banned}");
        }
        // The hook is invisible: no hook copy in the UI tables at all.
        assert!(!tables.contains("钩子"), "UI string mentions the hook");
        assert!(!tables.to_lowercase().contains("hook"), "UI string mentions the hook");
    }

    /// Template UI: zh + en strings, the overlay dropdown / 中-EN toggle, and
    /// the Settings section; no model names.
    #[test]
    fn template_ui_has_both_languages() {
        let tables = include_str!("../../src/i18n.ts");
        for s in [
            "templates: \"模板\"",
            "templates: \"Templates\"",
            "duplicate: \"复制\"",
            "duplicate: \"Duplicate\"",
            "generating: \"生成中…\"",
            "generating: \"Generating…\"",
            "tpl_plain: \"纯文字\"",
            "tpl_plain: \"Plain\"",
        ] {
            assert!(tables.contains(s), "missing {s}");
        }
        let overlay = include_str!("../../src/overlay/Overlay.tsx");
        assert!(overlay.contains("api.switchTemplate") && overlay.contains("ov-lang"));
        let section = include_str!("../../src/settings/TemplatesSection.tsx");
        for banned in ["Gemma", "Qwen", "Claude", "GPT"] {
            assert!(!section.contains(banned), "{banned}");
        }
    }

    /// Reply assistant: zh + en strings, keys 1-4 / Esc / Ctrl+Enter in its own
    /// component, the Settings field, and the backend messages in both languages.
    #[test]
    fn reply_ui_has_both_languages_and_its_keys() {
        let tables = include_str!("../../src/i18n.ts");
        for s in [
            "replyDiscard: \"放弃\"",
            "replyDiscard: \"Discard\"",
            "replyBack: \"返回\"",
            "replyBack: \"Back\"",
            "replyCopy: \"复制\"",
            "replyCopy: \"Copy\"",
            "replyRewriting: \"改写中…\"",
            "replyRewriting: \"Rewriting…\"",
            "replyAnalyzing: \"分析中…\"",
            "replyExpand: \"展开\"",
            "replyReason: \"原因\"",
            "replyAnalysis: \"分析\"",
        ] {
            assert!(tables.contains(s), "missing {s}");
        }
        let c = include_str!("../../src/overlay/ReplyOverlay.tsx");
        for s in ["/^[1-4]$/", "\"Escape\"", "e.ctrlKey || e.metaKey", "api.replyCopy", "api.replyCancelRewrite"] {
            assert!(c.contains(s), "ReplyOverlay lacks {s}");
        }
        let overlay = include_str!("../../src/overlay/Overlay.tsx");
        assert!(overlay.contains("<ReplyOverlay") && overlay.contains("if (replyActive) return;"));
        let settings = include_str!("../../src/settings/Settings.tsx");
        assert!(settings.contains("draft.reply_hotkey"));
        use crate::overlay::reply_no_message;
        use vprompt_core::prompt::lang::Lang;
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(reply_no_message(Lang::Zh, "Ctrl+Alt+R"), "先选中对方的消息再按 Ctrl+Alt+R");
            assert_eq!(reply_no_message(Lang::En, "Ctrl+Alt+R"), "Select the message first, then press Ctrl+Alt+R");
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(reply_no_message(Lang::Zh, "Ctrl+Alt+R"), "先选中对方的消息再按 ⌃⌥R");
            assert_eq!(reply_no_message(Lang::En, "Ctrl+Alt+R"), "Select the message first, then press ⌃⌥R");
        }
    }

    /// Onboarding must not claim the hotkey is unavailable just because it is
    /// deliberately not registered yet.
    #[test]
    fn onboarding_hides_the_unavailable_hotkey_banner() {
        let src = include_str!("../../src/onboarding/Onboarding.tsx");
        let banner = src
            .lines()
            .find(|l| l.contains("<HotkeyBanner"))
            .expect("banner usage");
        assert!(banner.contains("cur.hotkey_error &&"), "banner must be error-only: {banner}");
    }

    /// The license body (the only place a model name may appear) is behind a
    /// closed disclosure; the default view shows only functional copy.
    #[test]
    fn license_body_is_collapsed_by_default() {
        let src = include_str!("../../src/settings/LocalPanel.tsx");
        assert!(!src.contains("<details open"), "the disclosure must start closed");
        let details = src.find("<details").expect("license disclosure");
        let body = src.find("license-text").expect("license body");
        let title = src.find("obLicenseTitle").expect("license summary");
        let accept = src.find("obAccept").expect("accept button");
        assert!(title < details && details < body, "body nested in the disclosure");
        assert!(body < accept, "accept stays outside the body");
        // Static panel copy has no model name; the body is runtime license text.
        for banned in ["Gemma", "Qwen", "R2T2"] {
            assert!(!src.contains(banned), "panel copy contains {banned}");
        }
    }
}

/// An onboarded local setup loads its models at startup.
fn preload_at_launch(s: &crate::settings::Settings) -> bool {
    s.onboarded && s.mode == Mode::Local
}

/// Saving made local mode usable (onboarding finished, or local mode chosen).
fn preload_after_save(old: &crate::settings::Settings, new: &crate::settings::Settings) -> bool {
    preload_at_launch(new) && !preload_at_launch(old)
}

#[cfg(test)]
mod before_setup {
    use super::*;

    #[test]
    fn smoke_exit_flag_is_recognised() {
        assert!(smoke_exit_requested(&["vprompt", "--smoke-exit"]));
        assert!(!smoke_exit_requested(&["vprompt", "--autostart"]));
        assert!(!smoke_exit_requested(&["vprompt"]));
    }

    /// Commands can arrive before `.setup()`; the UI handle is still empty then.
    #[test]
    fn lazy_ui_calls_before_the_handle_are_noops() {
        let (ui, slot) = LazyUi::<tauri::Wry>::new();
        assert!(slot.get().is_none());
        ui.emit(UiEvent::Error { message: "early".into() });
        ui.show_overlay(true);
        ui.hide_overlay();
        assert!(!ui.owns_window(WindowHandle(1)));
    }

    /// Regression: the whole `AppState` (and thus the settings view a command
    /// reads) exists before setup; previously it was only managed at the end of
    /// setup, so early commands failed with "state not managed".
    #[test]
    fn state_and_settings_work_before_setup_runs() {
        let (state, slot) = build_state::<tauri::Wry>().expect("state");
        assert!(slot.get().is_none(), "setup has not attached the UI yet");
        let v = view(&state);
        assert!(!v.models_dir_resolved.is_empty());
        assert!(v.models_required_bytes > 0);
        assert!(v.resolved_lang == "zh" || v.resolved_lang == "en", "{}", v.resolved_lang);
        // First-call commands touch these fields; the snapshot must be real.
        assert!(!state.snapshot().hotkey.is_empty());
        assert!(state.settings_path.ends_with("settings.json"));
    }
}


#[cfg(test)]
mod permissions_status_tests {
    use super::*;

    #[test]
    fn permissions_status_serializes() {
        let s = PermissionsStatus { platform: "macos", accessibility: false, microphone: "not_determined" };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"platform":"macos","accessibility":false,"microphone":"not_determined"}"#
        );
    }
}

#[cfg(test)]
mod preload_tests {
    use super::*;
    use crate::settings::{Mode, Settings};

    fn s(onboarded: bool, mode: Mode) -> Settings {
        Settings { onboarded, mode, ..Settings::default() }
    }

    #[test]
    fn launch_preloads_only_an_onboarded_local_setup() {
        assert!(preload_at_launch(&s(true, Mode::Local)));
        assert!(!preload_at_launch(&s(false, Mode::Local)));
        assert!(!preload_at_launch(&s(true, Mode::Cloud)));
    }

    #[test]
    fn saving_preloads_when_local_mode_becomes_usable() {
        assert!(preload_after_save(&s(false, Mode::Local), &s(true, Mode::Local)), "onboarding finished");
        assert!(preload_after_save(&s(true, Mode::Cloud), &s(true, Mode::Local)), "switched to local");
        assert!(!preload_after_save(&s(true, Mode::Local), &s(true, Mode::Local)), "already loading or loaded");
        assert!(!preload_after_save(&s(true, Mode::Local), &s(true, Mode::Cloud)), "left local mode");
    }
}
