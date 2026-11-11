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

/// A cached UIA subtree (the real elements, or a fake in tests).
trait Tree: Sized {
    fn node(&self, depth: usize) -> UiaNode;
    fn children(&self) -> Vec<Self>;
}

impl Tree for IUIAutomationElement {
    fn node(&self, depth: usize) -> UiaNode {
        unsafe {
            let rect = self.CachedBoundingRectangle().unwrap_or_default();
            let ctype = self.CachedControlType().map(|c| c.0).unwrap_or(0);
            UiaNode {
                depth,
                name: self.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                ctype: if ctype == UIA_TextControlTypeId.0 { "Text".into() } else { ctype.to_string() },
                class: self.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                aid: self.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                left: rect.left,
                right: rect.right,
            }
        }
    }
    fn children(&self) -> Vec<Self> {
        unsafe {
            let Ok(kids) = self.GetCachedChildren() else { return Vec::new() };
            (0..kids.Length().unwrap_or(0)).filter_map(|i| kids.GetElement(i).ok()).collect()
        }
    }
}

/// Flattens a subtree into tree (pre)order with depths. False when it hit
/// `max` nodes: the walk is oldest-first, so the cut-off part holds the newest
/// messages and the result must not be used.
fn flatten<T: Tree>(el: &T, depth: usize, out: &mut Vec<UiaNode>, max: usize) -> bool {
    if out.len() >= max {
        return false;
    }
    out.push(el.node(depth));
    el.children().iter().all(|k| flatten(k, depth + 1, out, max))
}

/// The snapshot of the message list. None when the list was not found (no
/// whole-window guess), the walk was cut off, or no message was recognized.
fn snapshot_of<T: Tree>(list: Option<T>, max_nodes: usize) -> Option<ChatSnapshot> {
    let list = list?;
    let mut nodes = Vec::new();
    if !flatten(&list, 0, &mut nodes, max_nodes) {
        return None; // the newest messages were cut off
    }
    let mut snap = snapshot_from_tree(&nodes);
    if snap.items.is_empty() {
        return None;
    }
    let start = snap.items.len().saturating_sub(MAX_ITEMS);
    snap.items.drain(..start);
    Some(snap)
}

/// The message list (`chat-pane-list`) with its raw-view subtree cached in one call.
fn find_list(hwnd: HWND) -> Option<IUIAutomationElement> {
    unsafe {
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let cache = cache_request(&auto)?;
        let root = auto.ElementFromHandle(hwnd).ok()?;
        let by_id = auto.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(BSTR::from(LIST_ID))).ok()?;
        root.FindFirstBuildCache(TreeScope_Descendants, &by_id, &cache).ok()
    }
}

fn read(hwnd: HWND) -> Option<ChatSnapshot> {
    snapshot_of(find_list(hwnd), MAX_NODES)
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

    /// In-memory tree for the walk tests.
    struct Fake(UiaNode, Vec<Fake>);
    impl Tree for Fake {
        fn node(&self, depth: usize) -> UiaNode {
            UiaNode { depth, ..self.0.clone() }
        }
        fn children(&self) -> Vec<Self> {
            self.1.iter().map(|k| Fake(k.0.clone(), k.1.iter().map(clone_fake).collect())).collect()
        }
    }
    fn clone_fake(f: &Fake) -> Fake {
        Fake(f.0.clone(), f.1.iter().map(clone_fake).collect())
    }
    fn el(ctype: &str, name: &str, class: &str, aid: &str, kids: Vec<Fake>) -> Fake {
        let n = UiaNode { name: name.into(), ctype: ctype.into(), class: class.into(), aid: aid.into(), ..Default::default() };
        Fake(n, kids)
    }
    fn message(id: &str, text: &str) -> Fake {
        el(
            "Group",
            &format!("已发送 {text} 今天 11:47."),
            "fui-ChatMyMessage__body x",
            &format!("message-body-{id}"),
            vec![el("Group", text, "", &format!("content-{id}"), vec![el("Text", text, "", "", vec![])])],
        )
    }

    /// A message list: an old message, `filler` non-message nodes, the newest message.
    fn list(filler: usize) -> Fake {
        let mut kids = vec![message("1", "oldest")];
        kids.extend((0..filler).map(|_| el("Group", "", "", "", vec![])));
        kids.push(message("7", "newest"));
        el("Group", "", "fui-Chat", "chat-pane-list", kids)
    }

    #[test]
    fn the_message_list_is_read_when_complete() {
        let s = snapshot_of(Some(list(5)), 100).expect("snapshot");
        let texts: Vec<&str> = s.items.iter().map(|i| i.texts[0].as_str()).collect();
        assert_eq!(texts, vec!["oldest", "newest"]);
    }

    #[test]
    fn a_cut_off_walk_is_not_used() {
        // The newest message lies past the node budget: no stale snapshot.
        assert!(snapshot_of(Some(list(50)), 20).is_none());
    }

    #[test]
    fn no_message_list_means_no_snapshot() {
        assert!(snapshot_of(None::<Fake>, MAX_NODES).is_none());
    }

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
        let mut nodes = Vec::new();
        let complete = find_list(HWND(h as *mut _)).map(|l| flatten(&l, 0, &mut nodes, MAX_NODES));
        println!("list found and complete: {complete:?}");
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
