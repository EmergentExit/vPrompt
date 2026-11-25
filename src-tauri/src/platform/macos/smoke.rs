//! Manual smoke tests (need a real session; run with `--ignored`).

use super::ax;
use crate::platform::WindowHandle;

#[test]
#[ignore]
fn ax_reads_own_app_title() {
    let app = ax::app_element(std::process::id() as i32);
    // Without Accessibility permission the value is None; either way no panic.
    let _ = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle"));
    let _ = ax::children(&app);
}

fn sh(cmd: &str, args: &[&str]) -> String {
    let o = std::process::Command::new(cmd).args(args).output().expect("spawn");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// Ground-truth frontmost pid from LaunchServices. NSWorkspace.frontmostApplication
/// is only refreshed by a running main run loop, which a bare test binary lacks.
fn ls_front_pid() -> Option<u32> {
    let asn = sh("lsappinfo", &["front"]);
    let out = sh("lsappinfo", &["info", "-only", "pid", &asn]);
    out.rsplit('=').next()?.trim().parse().ok()
}

fn textedit_running() -> bool {
    !sh("pgrep", &["-x", "TextEdit"]).is_empty()
}

/// Opens TextEdit (a scratch document), remembers it, activates Finder, restores,
/// and checks TextEdit is frontmost again. Uses only TextEdit and Finder.
#[test]
#[ignore]
fn focus_roundtrip() {
    use super::focus::MacFocus;
    use crate::platform::Focus;

    // No Apple Events (osascript hangs on the Automation consent prompt here):
    // open a scratch file so TextEdit shows a document window of our own.
    let launched_by_us = !textedit_running();
    let file = std::env::temp_dir().join(format!("vprompt-focus-probe-{}.txt", std::process::id()));
    std::fs::write(&file, "focus probe").unwrap();
    sh("open", &["-a", "TextEdit", file.to_str().unwrap()]);
    std::thread::sleep(std::time::Duration::from_millis(2500));
    let f = MacFocus;
    let te_pid: u32 = sh("pgrep", &["-x", "TextEdit"]).lines().next().unwrap().parse().unwrap();
    let finder_pid: u32 = sh("pgrep", &["-x", "Finder"]).lines().next().unwrap().parse().unwrap();
    let wait = || std::thread::sleep(std::time::Duration::from_millis(1200));
    // A background process (like vPrompt) cannot rely on `open -a` to take focus,
    // so move to TextEdit with restore() itself, then remember it.
    println!("start: frontmost={:?}", ls_front_pid());
    f.restore(WindowHandle::mac(te_pid, 0));
    wait();
    let h = WindowHandle::mac(ls_front_pid().unwrap_or(0), f.foreground().window_id());
    println!("after restore(TextEdit): foreground pid={} window_id={} (TextEdit pid {})", h.pid(), h.window_id(), te_pid);
    let info = f.window_info(h);
    println!("info: process={:?} title_chars={:?}", info.as_ref().map(|i| &i.process), info.as_ref().map(|i| i.title.chars().count()));

    // Move away with LaunchServices (not restore), then test restore from a background process.
    sh("open", &["-a", "Finder"]);
    wait();
    let away = ls_front_pid();
    println!("after restore(Finder): frontmost={:?} (Finder pid {})", away, finder_pid);
    f.restore(h);
    wait();
    let back = ls_front_pid();
    println!("after restore(h): frontmost={:?}", back);

    // The scratch document is unmodified, so SIGTERM closes TextEdit without a save prompt.
    if launched_by_us {
        sh("kill", &[&te_pid.to_string()]);
    }
    let _ = std::fs::remove_file(&file);
    assert_eq!(h.pid(), te_pid, "restore(TextEdit) brought TextEdit to front");
    assert_eq!(away, Some(finder_pid));
    assert_eq!(back, Some(te_pid));
}

/// Prints process name and title length of the foreground window (no title text).
#[test]
#[ignore]
fn window_info_of_foreground() {
    use super::focus::MacFocus;
    use crate::platform::Focus;
    let f = MacFocus;
    let h = f.foreground();
    let i = f.window_info(h);
    println!(
        "handle pid={} window_id={} process={:?} title_chars={:?}",
        h.pid(),
        h.window_id(),
        i.as_ref().map(|i| i.process.clone()),
        i.as_ref().map(|i| i.title.chars().count())
    );
}

/// Runs an AppleScript with `args` passed as `argv` (no string splicing).
fn osa(lines: &[&str], args: &[&str]) -> String {
    let mut a: Vec<&str> = Vec::new();
    for l in lines {
        a.extend(["-e", l]);
    }
    a.extend_from_slice(args);
    sh("osascript", &a)
}

/// Live paste: a new TextEdit document of our own, clipboard set, TextEdit
/// verified frontmost (by pid) immediately before `paste_into`, text read back.
/// Only the document this test created (by name) is read and closed, and it is
/// closed before any assertion. Needs Accessibility for the test binary
/// (otherwise the outcome is NoPermission).
#[test]
#[ignore]
fn paste_into_textedit() {
    use super::PASTE_PROBE_TEXT;
    use super::focus::MacFocus;
    use crate::overlay::PasteOutcome;
    use crate::platform::{Clipboard, Focus};

    let doc = osa(
        &[
            "tell application \"TextEdit\" to activate",
            "tell application \"TextEdit\" to set d to make new document",
            "tell application \"TextEdit\" to get name of d",
        ],
        &[],
    );
    assert!(!doc.is_empty(), "TextEdit did not create a document");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    // No panics before the document is closed: failures surface as asserts below.
    let te_pid: u32 = sh("pgrep", &["-x", "TextEdit"]).lines().next().and_then(|l| l.parse().ok()).unwrap_or(0);
    let clip = super::clipboard::MacClipboard.set_text(PASTE_PROBE_TEXT);
    let f = MacFocus;
    f.restore(WindowHandle::mac(te_pid, 0));
    std::thread::sleep(std::time::Duration::from_millis(500));
    // No key is posted unless TextEdit is frontmost right now (paste_into checks again).
    let front = ls_front_pid();
    let out = (te_pid != 0 && clip.is_ok() && front == Some(te_pid)).then(|| f.paste_into(WindowHandle::mac(te_pid, 0)));
    std::thread::sleep(std::time::Duration::from_millis(500));
    let run = |cmd: &str| osa(&["on run argv", cmd, "end run"], &[&doc]);
    let text = run("tell application \"TextEdit\" to get text of document (item 1 of argv)");
    run("tell application \"TextEdit\" to close document (item 1 of argv) saving no");
    assert!(clip.is_ok(), "clipboard set failed");
    assert!(te_pid != 0, "TextEdit pid not found");
    assert_eq!(front, Some(te_pid), "TextEdit must be frontmost before any key is posted");
    assert_eq!(out, Some(PasteOutcome::Pasted));
    assert_eq!(text, PASTE_PROBE_TEXT);
}

/// Lists regular running apps with executable name, bundle id and the template
/// detected from the process name alone (no window titles are read or printed).
#[test]
#[ignore]
fn template_probe_running_apps() {
    use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    for app in apps.iter() {
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        let exe = app
            .executableURL()
            .and_then(|u| u.lastPathComponent())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle = app.bundleIdentifier().map(|s| s.to_string()).unwrap_or_default();
        let d = vprompt_core::template::detect(&exe, "", &[]);
        println!("exe={exe:?} bundle={bundle:?} template={} by={}", d.id, d.by.as_str());
    }
}
