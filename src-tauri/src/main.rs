// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // macOS llama-server watchdog: before logging, Tauri or the single-instance
    // check. `args_os` never panics on non-UTF-8 arguments.
    if let Some(code) = vprompt_lib::watchdog_main(std::env::args_os()) {
        std::process::exit(code)
    }
    vprompt_lib::run()
}
