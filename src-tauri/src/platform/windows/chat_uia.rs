//! Teams conversation via UI Automation (new Teams is a WebView2 app, Teams on
//! the web is a browser tab; both expose the page's accessibility tree, and
//! Chromium exposes each element's HTML `class` attribute as the UIA ClassName).
//!
//! Message elements are found, in order of preference:
//! 1. elements whose class has a Fluent chat token (`fui-ChatMessage`,
//!    `fui-ChatMyMessage`, Teams' own `...ChatMessage` / `...ChatMyMessage`);
//!    their `__author` / `__timestamp` parts give author and time;
//! 2. else the items of the visible list with the most text (`ListItem`s).
//!
//! Only raw facts are collected here (texts, class, horizontal bounds); author,
//! own-vs-other and the target block are decided in `vprompt_core::reply`.
//! Returns None on any error. Nothing read here is logged.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
    TreeScope_Children, TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ControlTypePropertyId, UIA_IsOffscreenPropertyId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
    UIA_NamePropertyId, UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use vprompt_core::reply::conversation::{ChatSnapshot, RawItem};

use crate::platform::{ChatReader, WindowHandle};

/// Message elements read from the bottom of the visible conversation.
const MAX_ITEMS: usize = 30;

pub struct UiaChatReader;

/// Cached facts of one element.
struct Node {
    el: IUIAutomationElement,
    name: String,
    class: String,
    ctype: i32,
    left: i32,
    right: i32,
}

struct Uia {
    auto: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    visible: IUIAutomationCondition,
}

impl Uia {
    fn new() -> Option<Uia> {
        unsafe {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let cache = auto.CreateCacheRequest().ok()?;
            for p in [UIA_NamePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_BoundingRectanglePropertyId] {
                cache.AddProperty(p).ok()?;
            }
            let visible = auto.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false)).ok()?;
            Some(Uia { auto, cache, visible })
        }
    }

    /// Visible elements under `el` (`children`: direct children only), with cached properties.
    fn find(&self, el: &IUIAutomationElement, children: bool) -> Vec<Node> {
        let scope = if children { TreeScope_Children } else { TreeScope_Descendants };
        let Ok(arr) = (unsafe { el.FindAllBuildCache(scope, &self.visible, &self.cache) }) else { return Vec::new() };
        let n = unsafe { arr.Length() }.unwrap_or(0);
        let mut out = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            let Ok(e) = (unsafe { arr.GetElement(i) }) else { continue };
            unsafe {
                let rect = e.CachedBoundingRectangle().unwrap_or_default();
                out.push(Node {
                    name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                    class: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                    ctype: e.CachedControlType().map(|c| c.0).unwrap_or(0),
                    left: rect.left,
                    right: rect.right,
                    el: e,
                });
            }
        }
        out
    }
}

/// True when a class attribute names a chat message root (not one of its parts).
fn is_message_class(class: &str) -> bool {
    class.split_whitespace().any(|tok| {
        let t = tok.to_lowercase();
        !t.contains("__") && (t.ends_with("chatmessage") || t.ends_with("chatmymessage"))
    })
}

fn has_part(class: &str, part: &str) -> bool {
    class.split_whitespace().any(|tok| tok.to_lowercase().ends_with(part))
}

/// One message element: explicit author / timestamp parts when present, and the
/// texts of its text elements in tree order.
fn raw_item(uia: &Uia, root: &Node) -> RawItem {
    let nodes = uia.find(&root.el, false);
    let part = |p: &str| {
        nodes.iter().find(|n| has_part(&n.class, p)).map(|n| {
            // A part is a container: its text is its name, else its first text child's.
            if !n.name.trim().is_empty() {
                n.name.clone()
            } else {
                uia.find(&n.el, false).into_iter().find(|c| !c.name.trim().is_empty()).map(|c| c.name).unwrap_or_default()
            }
        })
    };
    let author = part("__author");
    let time = part("__timestamp");
    let texts: Vec<String> = nodes
        .iter()
        .filter(|n| n.ctype == UIA_TextControlTypeId.0 && !n.name.trim().is_empty())
        .map(|n| n.name.clone())
        .filter(|t| Some(t) != author.as_ref() && Some(t) != time.as_ref())
        .collect();
    RawItem { name: root.name.clone(), texts, class: root.class.clone(), left: root.left, right: root.right, author, time }
}

fn read(hwnd: HWND) -> Option<ChatSnapshot> {
    let uia = Uia::new()?;
    let root = unsafe { uia.auto.ElementFromHandle(hwnd) }.ok()?;
    let all = uia.find(&root, false);
    let mut roots: Vec<&Node> = all.iter().filter(|n| is_message_class(&n.class)).collect();
    let fallback: Vec<Node>;
    if roots.is_empty() {
        // No chat markers: the list whose items carry the most text.
        let best = all
            .iter()
            .filter(|n| n.ctype == UIA_ListControlTypeId.0)
            .map(|l| {
                let items: Vec<Node> =
                    uia.find(&l.el, true).into_iter().filter(|c| c.ctype == UIA_ListItemControlTypeId.0).collect();
                let weight: usize = items.iter().map(|i| i.name.chars().count().max(1)).sum();
                (weight, items)
            })
            .max_by_key(|(w, _)| *w);
        fallback = best.map(|(_, items)| items).unwrap_or_default();
        roots = fallback.iter().collect();
    }
    if roots.is_empty() {
        return None;
    }
    let start = roots.len().saturating_sub(MAX_ITEMS);
    let roots = &roots[start..];
    let items: Vec<RawItem> = roots.iter().map(|r| raw_item(&uia, r)).collect();
    let list_left = roots.iter().map(|r| r.left).min().unwrap_or(0);
    let list_right = roots.iter().map(|r| r.right).max().unwrap_or(0);
    Some(ChatSnapshot { items, list_left, list_right, me: None })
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

    #[test]
    fn message_root_classes() {
        assert!(is_message_class("fui-ChatMessage ___abc"));
        assert!(is_message_class("fui-ChatMyMessage r1x"));
        assert!(!is_message_class("fui-ChatMessage__body ___x"));
        assert!(!is_message_class("fui-ChatMessage__author"));
        assert!(!is_message_class("ChatMessageList"));
        assert!(has_part("fui-ChatMessage__timestamp x", "__timestamp"));
    }

    /// Dev probe: switch to a Teams window within 5 s; prints the visible UIA
    /// tree (control type, class, name prefix) and what the reader returns.
    /// Prints message text to the console: run by hand only (`--ignored --nocapture`).
    #[test]
    #[ignore]
    fn teams_probe() {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        std::thread::sleep(std::time::Duration::from_secs(5));
        let hwnd = unsafe { GetForegroundWindow() };
        let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let uia = Uia::new().expect("uia");
        let root = unsafe { uia.auto.ElementFromHandle(hwnd) }.expect("root");
        for n in uia.find(&root, false) {
            let name: String = n.name.chars().take(40).collect();
            println!("ctype={} class={:?} x={}..{} name={name:?}", n.ctype, n.class.chars().take(70).collect::<String>(), n.left, n.right);
        }
        let snap = read(hwnd);
        println!("--- reader: {snap:#?}");
        if let Some(s) = snap {
            let (msgs, by) = vprompt_core::reply::conversation::parse_snapshot(&s);
            println!("--- own decided by {by:?}");
            for m in msgs {
                println!("own={} author={:?} time={:?} text={:?}", m.own, m.author, m.time, m.text);
            }
        }
    }
}
