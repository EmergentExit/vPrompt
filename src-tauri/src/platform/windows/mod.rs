pub mod audio;
pub mod autostart;
pub mod chat_uia;
pub mod clipboard_store;
pub mod clipboard;
pub mod credentials;
pub mod dialog;
pub mod focus;
pub mod job;
pub mod terminal_uia;
pub mod ui_lang;

use super::Platform;

/// Construct all Windows implementations in one place. The recorder is created
/// separately (`audio::CpalRecorder::new`) because it is not `Send`.
pub fn default_platform() -> Platform {
    Platform {
        clipboard: Box::new(clipboard::WinClipboard),
        focus: Box::new(focus::WinFocus),
        credentials: Box::new(credentials::WinCredentials::default()),
        terminal: Box::new(terminal_uia::UiaTerminalReader),
        chat: Box::new(chat_uia::UiaChatReader),
        clipboard_store: Box::new(clipboard_store::WinClipboardStore),
        keys: Box::new(clipboard_store::WinKeys),
    }
}

#[cfg(test)]
mod smoke {
    use super::*;
    use crate::platform::*;

    #[test]
    #[ignore]
    fn recorder_records_2s() {
        let mut r = audio::CpalRecorder::new(None);
        r.start().expect("start");
        let mut peak = 0f32;
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            peak = peak.max(r.level());
        }
        let c = r.stop().expect("stop");
        println!(
            "captured {} samples, rate {}, ch {}, peak level {peak}",
            c.samples.len(),
            c.rate,
            c.channels
        );
        assert!(!c.samples.is_empty());
    }

    #[test]
    #[ignore]
    fn clipboard_sets_text() {
        let p = default_platform();
        p.clipboard.set_text("vPrompt smoke test").expect("set");
        let got = arboard::Clipboard::new().unwrap().get_text().unwrap();
        println!("clipboard now: {got}");
        assert_eq!(got, "vPrompt smoke test");
    }

    #[test]
    #[ignore]
    fn focus_roundtrip() {
        let p = default_platform();
        let h = p.focus.foreground();
        println!("foreground handle {h:?}");
        p.focus.restore(h);
        assert_eq!(p.focus.foreground(), h);
    }

    #[test]
    #[ignore]
    fn window_info_of_foreground() {
        let p = default_platform();
        let h = p.focus.foreground();
        let info = p.focus.window_info(h).expect("window info");
        println!("foreground process {:?}, title chars {}", info.process, info.title.chars().count());
        assert!(info.process.to_lowercase().ends_with(".exe"), "{info:?}");
    }

    #[test]
    #[ignore]
    fn credentials_roundtrip_test_service() {
        let c = credentials::WinCredentials::with_service("vPrompt-test");
        c.set("dummy-secret").expect("set");
        assert_eq!(c.get().expect("get").as_deref(), Some("dummy-secret"));
        c.delete().expect("delete");
        assert_eq!(c.get().expect("get after delete"), None);
        println!("credentials set/get/delete ok (service vPrompt-test)");
    }

    #[test]
    #[ignore]
    fn ui_langid_reports() {
        let id = ui_langid();
        println!("ui langid: {id:?}");
        assert!(id.is_some());
    }

    #[test]
    #[ignore]
    fn terminal_text_or_none() {
        let p = default_platform();
        match p.terminal.foreground_terminal_text(20) {
            Some(t) => println!("terminal text ({} chars):\n{t}", t.len()),
            None => println!("terminal reader returned None (no Windows Terminal in foreground)"),
        }
    }
}
