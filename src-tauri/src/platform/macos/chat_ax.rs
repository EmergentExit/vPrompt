//! Teams conversation through the Accessibility API (cautious skeleton).
//!
//! New Teams on macOS (`com.microsoft.teams2`) is a WebView; its AX tree should
//! expose the HTML `id` as `AXDOMIdentifier` and the class attribute as
//! `AXDOMClassList`. Nothing here has been verified against a real Teams yet:
//! the reader returns a chat only when it finds the element whose DOM id is
//! `chat-pane-list` and the walk of its subtree completes; every other case is
//! None, so the caller falls back to the selected text. It only reads: it never
//! focuses Teams and never sends input. Nothing read here is logged.
//!
//! Known gap: `UiaNode::left/right` stay 0 (no AXPosition/AXSize yet), so the
//! own-versus-other side heuristic gets no geometry.

use std::time::{Duration, Instant};

use vprompt_core::reply::conversation::{ChatSnapshot, UiaNode, snapshot_from_tree};

use super::{ax, focus};
use crate::platform::{ChatReader, WindowHandle};

const TEAMS_BUNDLE: &str = "com.microsoft.teams2";
/// DOM id of the message list in new Teams (same page as on Windows).
const LIST_ID: &str = "chat-pane-list";
/// Message items kept from the bottom of the visible conversation.
const MAX_ITEMS: usize = 30;
/// Upper bound of nodes collected in the list subtree.
const MAX_NODES: usize = 20_000;
/// Upper bound of nodes visited while looking for the list.
const MAX_SEARCH: usize = 5_000;
/// Total time budget for the whole AX read (each AX call also has its own 0.5 s timeout).
const AX_DEADLINE: Duration = Duration::from_millis(1500);

pub struct MacChatReader;

/// An AX subtree (the real elements, or a fake in tests).
trait AxTree: Sized {
    fn node(&self, depth: usize) -> UiaNode;
    fn children(&self) -> Vec<Self>;
    /// The DOM id only (cheap: one attribute read).
    fn dom_id(&self) -> String;
}

impl AxTree for ax::AxElement {
    fn node(&self, depth: usize) -> UiaNode {
        let role = ax::string_attr(self, "AXRole").unwrap_or_default();
        let ctype = match role.as_str() {
            "AXStaticText" => "Text".to_string(),
            r => r.strip_prefix("AX").unwrap_or(r).to_string(),
        };
        let name = ax::string_attr(self, "AXDescription")
            .filter(|s| !s.is_empty())
            .or_else(|| ax::string_attr(self, "AXValue"))
            .or_else(|| ax::string_attr(self, "AXTitle"))
            .unwrap_or_default();
        UiaNode {
            depth,
            name,
            ctype,
            class: ax::string_list_attr(self, "AXDOMClassList").join(" "),
            aid: self.dom_id(),
            left: 0,
            right: 0,
        }
    }
    fn children(&self) -> Vec<Self> {
        ax::children(self)
    }
    fn dom_id(&self) -> String {
        ax::string_attr(self, "AXDOMIdentifier").unwrap_or_default()
    }
}

/// Flattens a subtree into pre-order with depths. False when it hit `max`
/// nodes or `expired()`: the walk is oldest-first, so the cut-off part holds the
/// newest messages and the result must not be used.
fn flatten<T: AxTree>(el: &T, depth: usize, out: &mut Vec<UiaNode>, max: usize, expired: &dyn Fn() -> bool) -> bool {
    if out.len() >= max || expired() {
        return false;
    }
    out.push(el.node(depth));
    el.children().iter().all(|k| flatten(k, depth + 1, out, max, expired))
}

/// Depth-first search over `roots` for the first node whose DOM id is `id`,
/// visiting at most `limit` nodes and stopping once `expired()`.
fn find_by_id<T: AxTree>(roots: Vec<T>, id: &str, limit: usize, expired: &dyn Fn() -> bool) -> Option<T> {
    let mut stack: Vec<T> = roots;
    stack.reverse();
    let mut seen = 0;
    while let Some(n) = stack.pop() {
        seen += 1;
        if seen > limit || expired() {
            return None;
        }
        if n.dom_id() == id {
            return Some(n);
        }
        let mut kids = n.children();
        kids.reverse();
        stack.extend(kids);
    }
    None
}

/// The snapshot of the message list. None when the list was not found (no
/// whole-window guess), the walk was cut off, or no message was recognized.
fn snapshot_of<T: AxTree>(list: Option<T>, max_nodes: usize, expired: &dyn Fn() -> bool) -> Option<ChatSnapshot> {
    let list = list?;
    let mut nodes = Vec::new();
    if !flatten(&list, 0, &mut nodes, max_nodes, expired) {
        return None;
    }
    let mut snap = snapshot_from_tree(&nodes);
    if snap.items.is_empty() {
        return None;
    }
    let start = snap.items.len().saturating_sub(MAX_ITEMS);
    snap.items.drain(..start);
    Some(snap)
}

/// The subtree under `root` as UIA-shaped nodes; None when it has more than
/// `max` nodes or the 1.5 s budget ran out.
pub(crate) fn ax_to_nodes(root: &ax::AxElement, max: usize) -> Option<Vec<UiaNode>> {
    let start = Instant::now();
    let mut out = Vec::new();
    flatten(root, 0, &mut out, max, &|| start.elapsed() >= AX_DEADLINE).then_some(out)
}

fn read(pid: u32) -> Option<ChatSnapshot> {
    let start = Instant::now();
    let expired = || start.elapsed() >= AX_DEADLINE;
    let app = ax::app_element(pid as i32);
    let list = find_by_id(ax::windows(&app), LIST_ID, MAX_SEARCH, &expired);
    snapshot_of(list, MAX_NODES, &expired)
}

impl ChatReader for MacChatReader {
    fn read_chat(&self, h: WindowHandle) -> Option<ChatSnapshot> {
        let pid = h.pid();
        if pid == 0 || focus::bundle_id(pid).as_deref() != Some(TEAMS_BUNDLE) {
            return None;
        }
        std::panic::catch_unwind(|| read(pid)).ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Clone)]
    struct Fake {
        id: &'static str,
        ctype: &'static str,
        name: &'static str,
        class: &'static str,
        kids: Vec<Fake>,
    }

    fn f(id: &'static str, ctype: &'static str, name: &'static str, class: &'static str, kids: Vec<Fake>) -> Fake {
        Fake { id, ctype, name, class, kids }
    }

    impl AxTree for Fake {
        fn node(&self, depth: usize) -> UiaNode {
            UiaNode {
                depth,
                name: self.name.into(),
                ctype: self.ctype.into(),
                class: self.class.into(),
                aid: self.id.into(),
                left: 0,
                right: 0,
            }
        }
        fn children(&self) -> Vec<Self> {
            self.kids.clone()
        }
        fn dom_id(&self) -> String {
            self.id.into()
        }
    }

    fn never() -> bool {
        false
    }

    fn message(i: &'static str, text: &'static str) -> Fake {
        f(
            i,
            "Group",
            "",
            "fui-ChatMessage__body",
            vec![f("", "Text", text, "", vec![])],
        )
    }

    fn list(kids: Vec<Fake>) -> Fake {
        f("chat-pane-list", "List", "", "fui-Chat", kids)
    }

    #[test]
    fn missing_list_is_none() {
        let window = f("", "Window", "", "", vec![f("other", "Group", "", "", vec![])]);
        let found = find_by_id(vec![window], LIST_ID, 100, &never);
        assert!(found.is_none());
        assert!(snapshot_of::<Fake>(None, 100, &never).is_none());
    }

    #[test]
    fn list_is_found_below_other_nodes() {
        let window = f("", "Window", "", "", vec![f("x", "Group", "", "", vec![list(vec![])])]);
        assert!(find_by_id(vec![window], LIST_ID, 100, &never).is_some());
    }

    #[test]
    fn cut_off_walk_is_none() {
        let l = list(vec![message("message-body-1", "a"), message("message-body-2", "b")]);
        assert!(snapshot_of(Some(l.clone()), 3, &never).is_none());
        let mut out = Vec::new();
        assert!(!flatten(&l, 0, &mut out, 3, &never));
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn expired_deadline_is_none() {
        let l = list(vec![message("message-body-1", "a")]);
        let calls = Cell::new(0);
        let expired = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        assert!(snapshot_of(Some(l), 100, &expired).is_none());
    }

    #[test]
    fn complete_walk_is_flattened_in_order() {
        let l = list(vec![message("message-body-1", "a")]);
        let mut out = Vec::new();
        assert!(flatten(&l, 0, &mut out, 100, &never));
        let shape: Vec<(usize, &str)> = out.iter().map(|n| (n.depth, n.ctype.as_str())).collect();
        assert_eq!(shape, vec![(0, "List"), (1, "Group"), (2, "Text")]);
    }

    #[test]
    fn other_app_is_none() {
        // This test process is not Teams.
        assert!(MacChatReader.read_chat(WindowHandle::mac(std::process::id(), 0)).is_none());
        assert!(MacChatReader.read_chat(WindowHandle(0)).is_none());
    }

    /// Read-only live probe for a tester with Teams running (see
    /// docs/macos-testers.md). Prints the node count and a histogram of AX
    /// roles and DOM class names only, never names, values, descriptions or
    /// titles. Never focuses Teams and never sends input.
    #[test]
    #[ignore]
    fn teams_ax_probe() {
        let Some(pid) = focus::pid_of_bundle(TEAMS_BUNDLE) else {
            println!("Teams not running");
            return;
        };
        let start = Instant::now();
        let expired = || start.elapsed() >= Duration::from_secs(5);
        let app = ax::app_element(pid as i32);
        let wins = ax::windows(&app);
        println!("windows={}", wins.len());
        let mut roles: std::collections::BTreeMap<String, usize> = Default::default();
        let mut classes: std::collections::BTreeMap<String, usize> = Default::default();
        let mut total = 0usize;
        let mut has_list = false;
        let mut stack: Vec<ax::AxElement> = wins;
        while let Some(n) = stack.pop() {
            if total >= 50_000 || expired() {
                println!("walk cut off");
                break;
            }
            total += 1;
            *roles.entry(ax::string_attr(&n, "AXRole").unwrap_or_default()).or_default() += 1;
            for c in ax::string_list_attr(&n, "AXDOMClassList") {
                *classes.entry(c).or_default() += 1;
            }
            has_list |= ax::string_attr(&n, "AXDOMIdentifier").as_deref() == Some(LIST_ID);
            stack.extend(ax::children(&n));
        }
        println!("nodes={total} chat-pane-list={has_list}");
        for (r, c) in &roles {
            println!("role {r}: {c}");
        }
        let mut cs: Vec<_> = classes.into_iter().collect();
        cs.sort_by_key(|c| std::cmp::Reverse(c.1));
        for (c, n) in cs.iter().take(40) {
            println!("class {c}: {n}");
        }
    }
}
