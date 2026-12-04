mod app;
mod audio_proc;
mod backend;
mod capture;
mod flow;
#[cfg(test)]
mod flow_it;
mod hookbin;
mod hotkey;
mod local;
mod insert;
mod logging;
// Used by the Windows-only vText migration.
#[cfg_attr(not(windows), allow(dead_code))]
mod migrate;
mod overlay;
mod platform;
mod recorder;
mod selection;
mod settings;
#[cfg(test)]
mod soak;
mod tray;

/// `Some(exit code)` when the process was started as a llama-server watchdog
/// (`--watchdog <app_pid> <child_pid>`, macOS only); `main` must call it
/// before anything else. Always `None` on other platforms.
pub fn watchdog_main<I, S>(args: I) -> Option<i32>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    #[cfg(target_os = "macos")]
    {
        platform::macos::watchdog::watchdog_main(args)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = args;
        None
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    logging::init_default();
    logging::install_panic_hook();
    // Best-effort, idempotent; never blocks startup.
    migrate::run();
    // Managed before setup (and before any webview can call a command).
    let (state, ui_slot) = app::build_state::<tauri::Wry>()
        .expect("vPrompt state (data folder must be resolvable)");
    tauri::Builder::default()
        .manage(state)
        // Must be the first plugin: a second launch exits quietly and asks the
        // running instance to show its Settings window.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            overlay::show_settings(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(hotkey::plugin())
        .setup(move |app| app::setup(app, ui_slot.clone()))
        .invoke_handler(tauri::generate_handler![
            app::get_settings,
            app::save_settings,
            app::set_api_key,
            app::has_api_key,
            app::install_claude_hooks,
            app::uninstall_claude_hooks,
            app::claude_hooks_status,
            app::list_sessions,
            app::pick_session,
            app::choose,
            app::save_overlay_pos,
            app::begin_overlay_drag,
            app::apply_edit,
            app::switch_template,
            app::reply_pick,
            app::reply_back,
            app::reply_set_draft,
            app::reply_copy,
            app::reply_cancel,
            app::reply_cancel_rewrite,
            app::builtin_template_instructions,
            app::start_mic_test,
            app::stop_mic_test,
            app::cancel,
            app::set_template,
            app::record_start,
            app::record_stop,
            app::local_status,
            app::start_download,
            app::r2t2_license,
            app::pick_folder,
            app::open_log_folder,
            app::permissions_status,
            app::request_accessibility,
            app::open_microphone_settings,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, ev| app::on_run_event(app, ev));
}
