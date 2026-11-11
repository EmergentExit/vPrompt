//! Teams conversation via UI Automation. New Teams is a WebView2 app (Teams on
//! the web is a browser tab with the same page); Chromium exposes each
//! element's HTML `class` as the UIA ClassName and its `id` as AutomationId.
//!
//! Verified on the real app (2026-11-11, self-chat, raw view): the message list
//! is the element with AutomationId `chat-pane-list` (class `fui-Chat`). Each
//! message has a `fui-ChatMyMessage__body` (own) / `fui-ChatMessage__body`
//! (other side) element with id `message-body-<id>`, its text in the child
//! `content-<id>`, and the author in the sibling `author-<id>`. There is no
//! element whose class root is `fui-ChatMyMessage` itself.
//!
//! This module only collects the raw subtree (one cross-process call with a
//! subtree cache); `vprompt_core::reply::conversation::snapshot_from_tree`
//! interprets it. Returns None on any error. Nothing read here is logged.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, TreeScope_Descendants,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::core::BSTR;
use vprompt_core::reply::conversation::{ChatSnapshot, UiaNode, snapshot_from_tree};

use crate::platform::{ChatReader, WindowHandle};

/// Message items kept from the bottom of the visible conversation.
const MAX_ITEMS: usize = 30;
/// Upper bound of nodes collected (a long chat history in the tree).
const MAX_NODES: usize = 20_000;
/// AutomationId of the message list in new Teams.
const LIST_ID: &str = "chat-pane-list";

pub struct UiaChatReader;

fn cache_request(auto: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let cache = auto.CreateCacheRequest().ok()?;
        for p in [
            UIA_NamePropertyId,
            UIA_ClassNamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId,
        ] {
            cache.AddProperty(p).ok()?;
        }
        // The whole subtree in one call, raw view (message parts are plain groups).
        cache.SetTreeScope(TreeScope_Subtree).ok()?;
        cache.SetTreeFilter(&auto.RawViewCondition().ok()?).ok()?;
        Some(cache)
    }
}

/// Flattens a cached subtree into tree (pre)order with depths.
fn flatten(el: &IUIAutomationElement, depth: usize, out: &mut Vec<UiaNode>) {
    if out.len() >= MAX_NODES {
        return;
    }
    unsafe {
        let rect = el.CachedBoundingRectangle().unwrap_or_default();
        let ctype = el.CachedControlType().map(|c| c.0).unwrap_or(0);
        out.push(UiaNode {
            depth,
            name: el.CachedName().map(|s| s.to_string()).unwrap_or_default(),
            ctype: if ctype == UIA_TextControlTypeId.0 { "Text".into() } else { ctype.to_string() },
            class: el.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
            aid: el.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
            left: rect.left,
            right: rect.right,
        });
        let Ok(kids) = el.GetCachedChildren() else { return };
        for i in 0..kids.Length().unwrap_or(0) {
            if let Ok(k) = kids.GetElement(i) {
                flatten(&k, depth + 1, out);
            }
        }
    }
}

/// The raw subtree of the message list (or of the whole window when the list id is absent).
fn collect(hwnd: HWND) -> Option<Vec<UiaNode>> {
    unsafe {
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let cache = cache_request(&auto)?;
        let root = auto.ElementFromHandle(hwnd).ok()?;
        let by_id = auto.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(LIST_ID))).ok()?;
        let top = match root.FindFirstBuildCache(TreeScope_Descendants, &by_id, &cache) {
            Ok(list) => list,
            Err(_) => root.BuildUpdatedCache(&cache).ok()?,
        };
        let mut nodes = Vec::new();
        flatten(&top, 0, &mut nodes);
        Some(nodes)
    }
}

fn read(hwnd: HWND) -> Option<ChatSnapshot> {
    let nodes = collect(hwnd)?;
    let mut snap = snapshot_from_tree(&nodes);
    if snap.items.is_empty() {
        return None;
    }
    let start = snap.items.len().saturating_sub(MAX_ITEMS);
    snap.items.drain(..start);
    Some(snap)
}

impl ChatReader for UiaChatReader {
    fn read_chat(&self, h: WindowHandle) -> Option<ChatSnapshot> {
        let hwnd = HWND(h.0 as *mut _);
        if h.0 == 0 || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return None;
        }
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let raw = h.0;
        let r = std::panic::catch_unwind(move || read(HWND(raw as *mut _))).ok().flatten();
        if init.is_ok() {
            unsafe { CoUninitialize() };
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live check against a running, signed-in Teams: finds the Teams main
    /// window (no input is sent to it), prints the message-list node count, the
    /// snapshot and the parsed messages, and what the reply flow would do.
    /// Prints message text to the console: run by hand only
    /// (`cargo test -p vprompt --lib -- --ignored --nocapture teams_probe`).
    #[test]
    #[ignore]
    fn teams_probe() {
        use crate::platform::Focus;
        use crate::platform::windows::focus::WinFocus;
        use windows::Win32::Foundation::LPARAM;
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};
        use windows::core::BOOL;

        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            let found = unsafe { &mut *(l.0 as *mut Vec<isize>) };
            if unsafe { IsWindowVisible(h) }.as_bool() {
                let info = WinFocus.window_info(WindowHandle(h.0 as isize)).unwrap_or_default();
                if info.process.eq_ignore_ascii_case("ms-teams.exe") && info.title.contains("Microsoft Teams") {
                    found.push(h.0 as isize);
                }
            }
            BOOL(1)
        }
        let mut found: Vec<isize> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
        }
        let Some(&h) = found.first() else {
            println!("no Teams window");
            return;
        };
        let title = WinFocus.window_info(WindowHandle(h)).unwrap_or_default().title;
        println!("teams window title: {title}");
        let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let t = std::time::Instant::now();
        let nodes = collect(HWND(h as *mut _)).unwrap_or_default();
        println!(
            "collected {} nodes in {} ms (root aid {:?})",
            nodes.len(),
            t.elapsed().as_millis(),
            nodes.first().map(|n| &n.aid)
        );
        let snap = UiaChatReader.read_chat(WindowHandle(h));
        println!("--- snapshot: {snap:#?}");
        if let Some(s) = snap {
            let (msgs, by) = vprompt_core::reply::conversation::parse_snapshot(&s);
            println!("--- own decided by {by:?}, trusted {}", vprompt_core::reply::conversation::trusted(by));
            for m in &msgs {
                println!("own={} author={:?} time={:?} text={:?}", m.own, m.author, m.time, m.text);
            }
            println!(
                "--- target: {:?}",
                vprompt_core::reply::conversation::target_block(&msgs).map(|c| c.target_text())
            );
        } else {
            println!("--- reader returned None: the reply flow uses the selection");
        }
    }
}
