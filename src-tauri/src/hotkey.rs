//! Global hold-to-talk hotkey (`tauri-plugin-global-shortcut`). Press/release
//! events are queued to one worker thread so the controller sees them in order
//! and its blocking work (recorder start/stop) never runs on the UI thread.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_global_shortcut::{
    Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
};

use crate::app::AppState;
use crate::flow::Controller;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyMsg {
    Press,
    Release,
    /// The reply hotkey was pressed (its release is ignored).
    Reply,
}

/// What a shortcut event means: the reply hotkey (press only), else the
/// dictation hotkey (press and release).
/// `reply_id` is the registered reply shortcut's id (0: none); read lock-free
/// on the main thread, where registration also runs.
pub fn route(shortcut: &Shortcut, state: ShortcutState, reply_id: u32) -> Option<HotkeyMsg> {
    let is_reply = reply_id != 0 && shortcut.id() == reply_id;
    match (is_reply, state) {
        (true, ShortcutState::Pressed) => Some(HotkeyMsg::Reply),
        (true, ShortcutState::Released) => None,
        (false, ShortcutState::Pressed) => Some(HotkeyMsg::Press),
        (false, ShortcutState::Released) => Some(HotkeyMsg::Release),
    }
}

/// Id of a hotkey string for `route` (0 when absent or invalid).
pub fn shortcut_id(hotkey: Option<&str>) -> u32 {
    hotkey.and_then(|h| parse(h).ok()).map(|s| s.id()).unwrap_or(0)
}

/// Level meter / auto-stop tick period while listening.
const TICK: Duration = Duration::from_millis(50);

/// The plugin; its handler forwards to the worker queued in `AppState`.
pub fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            if let Some(st) = app.try_state::<AppState>() {
                let reply = st.reply_shortcut_id.load(std::sync::atomic::Ordering::SeqCst);
                if let Some(msg) = route(shortcut, event.state, reply) {
                    let _ = st.hotkey_tx.send(msg);
                }
            }
        })
        .build()
}

/// Worker that drives the controller from hotkey messages, plus the ticker.
pub fn spawn_worker(c: Arc<Controller>) -> mpsc::Sender<HotkeyMsg> {
    let (tx, rx) = mpsc::channel::<HotkeyMsg>();
    let worker = c.clone();
    std::thread::Builder::new()
        .name("vprompt-hotkey".into())
        .spawn(move || {
            for msg in rx {
                match msg {
                    HotkeyMsg::Press => worker.press(),
                    HotkeyMsg::Release => worker.release(),
                    HotkeyMsg::Reply => worker.reply_press(),
                }
            }
        })
        .expect("spawn hotkey worker");
    std::thread::Builder::new()
        .name("vprompt-tick".into())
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

/// UI name of a key code ("A", "1", "F5", "Space", "Up").
fn key_name(code: Code) -> String {
    let s = code.to_string();
    if let Some(rest) = s.strip_prefix("Key").filter(|r| r.len() == 1) {
        return rest.to_string();
    }
    if let Some(rest) = s.strip_prefix("Digit").filter(|r| r.len() == 1) {
        return rest.to_string();
    }
    match s.as_str() {
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        other => other,
    }
    .to_string()
}

fn is_fkey(name: &str) -> bool {
    name.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n))
}

/// Canonical form stored in Settings, e.g. `Ctrl+Shift+Space`. Rejects empty
/// input, modifier-only combinations and bare letter/digit keys (those would
/// swallow normal typing); F-keys may stand alone.
pub fn normalize(hotkey: &str) -> Result<String, String> {
    if hotkey.trim().is_empty() {
        return Err("hotkey_empty".into());
    }
    let sc = parse(hotkey)?;
    let key = key_name(sc.key);
    if sc.mods.is_empty() && !is_fkey(&key) {
        return Err("hotkey_needs_modifier".into());
    }
    let mut parts = Vec::new();
    if sc.mods.contains(Modifiers::CONTROL) {
        parts.push("Ctrl");
    }
    if sc.mods.contains(Modifiers::ALT) {
        parts.push("Alt");
    }
    if sc.mods.contains(Modifiers::SHIFT) {
        parts.push("Shift");
    }
    if sc.mods.contains(Modifiers::SUPER) {
        parts.push("Super");
    }
    parts.push(&key);
    Ok(parts.join("+"))
}

/// OS hotkey registration (the global-shortcut plugin; a fake in tests).
pub trait Registrar {
    fn register(&self, hotkey: &str) -> Result<(), String>;
    fn unregister(&self, hotkey: &str);
}

pub struct PluginRegistrar<'a, R: Runtime>(pub &'a AppHandle<R>);

impl<R: Runtime> Registrar for PluginRegistrar<'_, R> {
    fn register(&self, hotkey: &str) -> Result<(), String> {
        let sc = parse(hotkey)?;
        let gs = self.0.global_shortcut();
        if gs.is_registered(sc) {
            return Ok(());
        }
        gs.register(sc).map_err(|e| format!("hotkey_unavailable: {e}"))
    }
    fn unregister(&self, hotkey: &str) {
        if let Ok(sc) = parse(hotkey) {
            let _ = self.0.global_shortcut().unregister(sc);
        }
    }
}

/// Makes `new` the active hotkey and persists the settings, keeping both
/// consistent:
/// - registers `new` whenever it is not the active registration (also when the
///   string did not change but the earlier registration failed);
/// - on registration failure the previous hotkey stays active and nothing is saved;
/// - on save failure the previous registration is restored.
///
/// Returns the hotkey that is active afterwards (Ok) or the error.
#[cfg_attr(not(test), allow(dead_code))]
pub fn apply(
    reg: &dyn Registrar,
    active: Option<&str>,
    new: &str,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    parse(new)?;
    let changed = active != Some(new);
    if changed {
        if let Some(a) = active {
            reg.unregister(a);
        }
        if let Err(e) = reg.register(new) {
            if let Some(a) = active {
                let _ = reg.register(a);
            }
            return Err(e);
        }
    }
    if let Err(e) = save() {
        if changed {
            reg.unregister(new);
            if let Some(a) = active {
                let _ = reg.register(a);
            }
        }
        return Err(e);
    }
    Ok(new.to_string())
}

/// Outcome of `apply_pair`: the active dictation hotkey, and the reply hotkey
/// or why it could not be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairResult {
    pub hotkey: String,
    pub reply: Result<String, String>,
}

/// `apply` for the dictation and the reply hotkey together (`[dictation, reply]`).
/// Both old registrations are released before the new ones are made, so the two
/// can be swapped. A dictation registration failure or a save failure restores
/// the previous pair and saves nothing. A reply hotkey that cannot be registered
/// does not block the save: it is returned in `PairResult::reply` (`reply_` prefix).
/// Invalid or identical hotkeys are input errors and change nothing.
pub fn apply_pair(
    reg: &dyn Registrar,
    active: [Option<&str>; 2],
    new: [&str; 2],
    save: impl FnOnce() -> Result<(), String>,
) -> Result<PairResult, String> {
    parse(new[0])?;
    parse(new[1]).map_err(|e| format!("reply_{e}"))?;
    if parse(new[0]) == parse(new[1]) {
        return Err("reply_hotkey_same".into());
    }
    let changed = active != [Some(new[0]), Some(new[1])];
    let restore = |made: &[&str]| {
        for m in made {
            reg.unregister(m);
        }
        for a in active.iter().flatten() {
            let _ = reg.register(a);
        }
    };
    let mut reply: Result<String, String> = Ok(new[1].to_string());
    let mut made: Vec<&str> = Vec::new();
    if changed {
        for a in active.iter().flatten() {
            reg.unregister(a);
        }
        if let Err(e) = reg.register(new[0]) {
            restore(&[]);
            return Err(e);
        }
        made.push(new[0]);
        match reg.register(new[1]) {
            Ok(()) => made.push(new[1]),
            Err(e) => reply = Err(format!("reply_{e}")),
        }
    }
    if let Err(e) = save() {
        if changed {
            restore(&made);
        }
        return Err(e);
    }
    Ok(PairResult { hotkey: new[0].to_string(), reply })
}

/// User-facing reason for a hotkey that could not be registered.
pub fn unavailable_message(lang: vprompt_core::prompt::lang::Lang, hotkey: &str) -> String {
    match lang {
        vprompt_core::prompt::lang::Lang::Zh => format!("热键 {hotkey} 已被其他程序占用，请在设置里换一个"),
        vprompt_core::prompt::lang::Lang::En => {
            format!("The hotkey {hotkey} is used by another program; choose another one in Settings")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkey_parses() {
        let a = parse(crate::settings::DEFAULT_HOTKEY).unwrap();
        let b = parse("ctrl+shift+space").unwrap();
        assert_eq!(a, b);
        assert!(parse("Ctrl+Alt+Nope").is_err());
    }

    #[test]
    fn normalize_gives_the_canonical_form() {
        assert_eq!(normalize("ctrl+shift+space").unwrap(), "Ctrl+Shift+Space");
        assert_eq!(normalize("ALT+F4").unwrap(), "Alt+F4");
        assert_eq!(normalize("super+keya").unwrap(), "Super+A");
        assert_eq!(normalize("control+digit1").unwrap(), "Ctrl+1");
        assert_eq!(normalize("ctrl+alt+shift+arrowup").unwrap(), "Ctrl+Alt+Shift+Up");
        assert_eq!(normalize(crate::settings::DEFAULT_HOTKEY).unwrap(), crate::settings::DEFAULT_HOTKEY);
    }

    #[test]
    fn normalize_rejects_empty_modifier_only_and_bare_keys() {
        assert_eq!(normalize("").unwrap_err(), "hotkey_empty");
        assert_eq!(normalize("  ").unwrap_err(), "hotkey_empty");
        assert!(normalize("Ctrl+Shift").is_err());
        assert!(normalize("Ctrl").is_err());
        assert_eq!(normalize("a").unwrap_err(), "hotkey_needs_modifier");
        assert_eq!(normalize("1").unwrap_err(), "hotkey_needs_modifier");
        // F-keys may stand alone.
        assert_eq!(normalize("F5").unwrap(), "F5");
        assert!(normalize("Ctrl+Alt+Nope").is_err());
    }

    /// Records calls; hotkeys in `taken` cannot be registered.
    #[derive(Default)]
    struct FakeReg {
        taken: Vec<String>,
        active: std::sync::Mutex<Vec<String>>,
        calls: std::sync::Mutex<Vec<String>>,
    }
    impl Registrar for FakeReg {
        fn register(&self, h: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("+{h}"));
            if self.taken.iter().any(|t| t == h) {
                return Err("hotkey_unavailable: taken".into());
            }
            self.active.lock().unwrap().push(h.to_string());
            Ok(())
        }
        fn unregister(&self, h: &str) {
            self.calls.lock().unwrap().push(format!("-{h}"));
            self.active.lock().unwrap().retain(|a| a != h);
        }
    }

    #[test]
    fn apply_registers_saves_and_reverts() {
        // Same string, but nothing active (startup registration failed): retried.
        let r = FakeReg::default();
        assert_eq!(apply(&r, None, "Ctrl+Shift+Space", || Ok(())).unwrap(), "Ctrl+Shift+Space");
        assert_eq!(*r.active.lock().unwrap(), vec!["Ctrl+Shift+Space"]);

        // Already active and unchanged: no re-registration, just save.
        let r = FakeReg::default();
        apply(&r, Some("Ctrl+Shift+Space"), "Ctrl+Shift+Space", || Ok(())).unwrap();
        assert!(r.calls.lock().unwrap().is_empty());

        // New hotkey taken: old one restored, nothing saved.
        let r = FakeReg { taken: vec!["Alt+Space".into()], ..Default::default() };
        r.active.lock().unwrap().push("Ctrl+Shift+Space".into());
        let mut saved = false;
        let e = apply(&r, Some("Ctrl+Shift+Space"), "Alt+Space", || {
            saved = true;
            Ok(())
        })
        .unwrap_err();
        assert!(e.starts_with("hotkey_unavailable"), "{e}");
        assert!(!saved);
        assert_eq!(*r.active.lock().unwrap(), vec!["Ctrl+Shift+Space"]);

        // Save fails: the new registration is undone, the old one restored.
        let r = FakeReg::default();
        r.active.lock().unwrap().push("Ctrl+Shift+Space".into());
        let e = apply(&r, Some("Ctrl+Shift+Space"), "Ctrl+Alt+F9", || Err("save_failed: disk".into())).unwrap_err();
        assert_eq!(e, "save_failed: disk");
        assert_eq!(*r.active.lock().unwrap(), vec!["Ctrl+Shift+Space"]);

        // Invalid string: nothing touched.
        let r = FakeReg::default();
        assert!(apply(&r, Some("Ctrl+Shift+Space"), "Ctrl+Nope", || Ok(())).is_err());
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn reply_shortcut_press_is_routed_and_its_release_ignored() {
        let reply = parse("Alt+Shift+R").unwrap();
        let dict = parse("Ctrl+Shift+Space").unwrap();
        let r = reply.id();
        assert_eq!(route(&reply, ShortcutState::Pressed, r), Some(HotkeyMsg::Reply));
        assert_eq!(route(&reply, ShortcutState::Released, r), None);
        assert_eq!(route(&dict, ShortcutState::Pressed, r), Some(HotkeyMsg::Press));
        assert_eq!(route(&dict, ShortcutState::Released, r), Some(HotkeyMsg::Release));
        // No reply hotkey registered: everything is dictation.
        assert_eq!(route(&dict, ShortcutState::Pressed, 0), Some(HotkeyMsg::Press));
    }
    #[test]
    fn default_reply_hotkey_is_valid_and_differs() {
        assert_eq!(normalize(crate::settings::DEFAULT_REPLY_HOTKEY).unwrap(), "Alt+Shift+R");
        assert_ne!(crate::settings::DEFAULT_REPLY_HOTKEY, crate::settings::DEFAULT_HOTKEY);
    }

    #[test]
    fn apply_pair_registers_both_and_saves() {
        let r = FakeReg::default();
        let got = apply_pair(&r, [None, None], ["Ctrl+Shift+Space", "Alt+Shift+R"], || Ok(())).unwrap();
        assert_eq!(got, PairResult { hotkey: "Ctrl+Shift+Space".into(), reply: Ok("Alt+Shift+R".into()) });
        assert_eq!(*r.active.lock().unwrap(), vec!["Ctrl+Shift+Space", "Alt+Shift+R"]);

        // Unchanged pair: nothing re-registered.
        let r = FakeReg::default();
        apply_pair(&r, [Some("Ctrl+Shift+Space"), Some("Alt+Shift+R")], ["Ctrl+Shift+Space", "Alt+Shift+R"], || Ok(()))
            .unwrap();
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn apply_pair_can_swap_the_two_hotkeys() {
        let r = FakeReg::default();
        r.active.lock().unwrap().extend(["Ctrl+Shift+Space".to_string(), "Alt+Shift+R".to_string()]);
        apply_pair(&r, [Some("Ctrl+Shift+Space"), Some("Alt+Shift+R")], ["Alt+Shift+R", "Ctrl+Shift+Space"], || Ok(()))
            .unwrap();
        let mut a = r.active.lock().unwrap().clone();
        a.sort();
        assert_eq!(a, vec!["Alt+Shift+R", "Ctrl+Shift+Space"], "both still registered after a swap");
    }

    #[test]
    fn apply_pair_rejects_the_same_hotkey_twice() {
        let r = FakeReg::default();
        let e = apply_pair(&r, [None, None], ["Alt+Shift+R", "Alt+Shift+R"], || Ok(())).unwrap_err();
        assert_eq!(e, "reply_hotkey_same");
        assert!(r.calls.lock().unwrap().is_empty());
        // An invalid reply hotkey is reported as a reply error and touches nothing.
        let e = apply_pair(&r, [None, None], ["Ctrl+Shift+Space", "Alt+Nope"], || Ok(())).unwrap_err();
        assert!(e.starts_with("reply_invalid_hotkey"), "{e}");
        assert!(r.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_taken_reply_hotkey_does_not_block_the_save_and_save_failure_restores_both() {
        let r = FakeReg { taken: vec!["Alt+R".into()], ..Default::default() };
        r.active.lock().unwrap().extend(["Ctrl+Shift+Space".to_string(), "Alt+Shift+R".to_string()]);
        let mut saved = false;
        let got = apply_pair(&r, [Some("Ctrl+Shift+Space"), Some("Alt+Shift+R")], ["Ctrl+Alt+F9", "Alt+R"], || {
            saved = true;
            Ok(())
        })
        .unwrap();
        // Settings are saved and the dictation hotkey works; the reply hotkey reports its error.
        assert!(saved);
        assert_eq!(got.hotkey, "Ctrl+Alt+F9");
        assert!(got.reply.unwrap_err().starts_with("reply_hotkey_unavailable"));
        assert_eq!(*r.active.lock().unwrap(), vec!["Ctrl+Alt+F9"]);

        let r = FakeReg::default();
        r.active.lock().unwrap().extend(["Ctrl+Shift+Space".to_string(), "Alt+Shift+R".to_string()]);
        let e = apply_pair(&r, [Some("Ctrl+Shift+Space"), Some("Alt+Shift+R")], ["Ctrl+Alt+F9", "Alt+Shift+T"], || {
            Err("save_failed: disk".into())
        })
        .unwrap_err();
        assert_eq!(e, "save_failed: disk");
        let mut a = r.active.lock().unwrap().clone();
        a.sort();
        assert_eq!(a, vec!["Alt+Shift+R", "Ctrl+Shift+Space"]);
    }

    #[test]
    fn unavailable_message_zh_en() {
        use vprompt_core::prompt::lang::Lang;
        assert!(unavailable_message(Lang::Zh, "Ctrl+Alt+Space").contains("已被其他程序占用"));
        assert!(unavailable_message(Lang::En, "Ctrl+Alt+Space").contains("used by another program"));
    }
}
