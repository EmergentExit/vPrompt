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
mod overlay;
mod platform;
mod recorder;
mod settings;
#[cfg(test)]
mod soak;
mod tray;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(hotkey::plugin())
        .setup(app::setup)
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
            app::cancel,
            app::local_status,
            app::start_download,
            app::r2t2_license,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, ev| app::on_run_event(app, ev));
}
