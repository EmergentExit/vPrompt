//! Global hold-to-talk hotkey (`tauri-plugin-global-shortcut`). Press/release
//! events are queued to one worker thread so the controller sees them in order
//! and its blocking work (recorder start/stop) never runs on the UI thread.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::app::AppState;
use crate::flow::Controller;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyMsg {
    Press,
    Release,
}

/// Level meter / auto-stop tick period while listening.
const TICK: Duration = Duration::from_millis(50);

/// The plugin; its handler forwards to the worker queued in `AppState`.
pub fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _shortcut, event| {
            let msg = match event.state {
                ShortcutState::Pressed => HotkeyMsg::Press,
                ShortcutState::Released => HotkeyMsg::Release,
            };
            if let Some(st) = app.try_state::<AppState>() {
                let _ = st.hotkey_tx.send(msg);
            }
        })
        .build()
}

/// Worker that drives the controller from hotkey messages, plus the ticker.
pub fn spawn_worker(c: Arc<Controller>) -> mpsc::Sender<HotkeyMsg> {
    let (tx, rx) = mpsc::channel::<HotkeyMsg>();
    let worker = c.clone();
    std::thread::Builder::new()
        .name("vtext-hotkey".into())
        .spawn(move || {
            for msg in rx {
                match msg {
                    HotkeyMsg::Press => worker.press(),
                    HotkeyMsg::Release => worker.release(),
                }
            }
        })
        .expect("spawn hotkey worker");
    std::thread::Builder::new()
        .name("vtext-tick".into())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                c.tick();
            }
        })
        .expect("spawn tick thread");
    tx
}

pub fn parse(hotkey: &str) -> Result<Shortcut, String> {
    hotkey.trim().parse::<Shortcut>().map_err(|e| format!("invalid_hotkey: {e}"))
}

/// Registers `hotkey`, replacing `previous`. On failure the previous one is
/// registered again and the error returned ("invalid_hotkey: ..." or
/// "hotkey_unavailable: ...").
pub fn register<R: Runtime>(app: &AppHandle<R>, hotkey: &str, previous: Option<&str>) -> Result<(), String> {
    let new = parse(hotkey)?;
    let gs = app.global_shortcut();
    let old = previous.and_then(|p| parse(p).ok());
    if let Some(o) = old {
        if o == new && gs.is_registered(o) {
            return Ok(());
        }
        let _ = gs.unregister(o);
    }
    match gs.register(new) {
        Ok(()) => Ok(()),
        Err(e) => {
            if let Some(o) = old {
                let _ = gs.register(o);
            }
            Err(format!("hotkey_unavailable: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkey_parses() {
        let a = parse(crate::settings::DEFAULT_HOTKEY).unwrap();
        let b = parse("ctrl+alt+space").unwrap();
        assert_eq!(a, b);
        assert!(parse("Ctrl+Alt+Nope").is_err());
    }
}
