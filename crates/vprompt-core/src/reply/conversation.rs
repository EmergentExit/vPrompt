//! Chat conversation read from the screen (Teams via UI Automation) and the
//! message the reply assistant answers: the other side's newest contiguous block.
//!
//! The platform layer only collects raw UIA facts per message element
//! (`RawItem`); everything that decides author, text and "me vs them" is here,
//! so it can be tested without Teams.

use std::sync::LazyLock;

use regex::Regex;

/// Messages kept from the visible conversation (target block plus context).
pub const MAX_MESSAGES: usize = 12;

/// One message element as the UIA reader saw it. Read locally; never logged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawItem {
    /// UIA Name (the accessible label) of the message element.
    pub name: String,
    /// Names / values of the descendant text elements, in tree order.
    pub texts: Vec<String>,
    /// UIA ClassName. WebView2 (new Teams) exposes the HTML `class` attribute here.
    pub class: String,
    /// Horizontal bounds of the element in screen px (0, 0 when unknown).
    pub left: i32,
    pub right: i32,
    /// Author / timestamp read from dedicated parts of the element (Fluent
    /// `__author` / `__timestamp`); they win over the text heuristics and are
    /// not repeated in `texts`.
    pub author: Option<String>,
    pub time: Option<String>,
}

/// What the reader returns for the visible conversation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatSnapshot {
    pub items: Vec<RawItem>,
    /// Horizontal bounds of the message list (0, 0 when unknown).
    pub list_left: i32,
    pub list_right: i32,
}

/// One parsed message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub author: Option<String>,
    pub time: Option<String>,
    pub text: String,
    /// Written by the user.
    pub own: bool,
}

/// How "me vs them" was decided (for the report / debugging; never logged with text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnBy {
    /// Own-message class markers in the UIA tree (Fluent `ChatMyMessage` etc.).
    Marker,
    /// Own messages are right-aligned in the list.
    Alignment,
    /// Nothing told them apart: every message counts as the other side's.
    None,
}

/// The message to answer plus earlier context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// The other side's newest contiguous block (oldest first, never empty).
    pub target: Vec<Message>,
    /// Messages before the target block (oldest first).
    pub context: Vec<Message>,
}

impl Conversation {
    /// A conversation from a plain text selection: one message, no context.
    pub fn from_selection(text: &str) -> Option<Conversation> {
        let text = text.replace("\r\n", "\n").trim().to_string();
        if text.is_empty() {
            return None;
        }
        Some(Conversation { target: vec![Message { author: None, time: None, text, own: false }], context: Vec::new() })
    }

    /// The target block as one text.
    pub fn target_text(&self) -> String {
        self.target.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    /// Author of the target block, when known.
    pub fn target_author(&self) -> Option<&str> {
        self.target.iter().rev().find_map(|m| m.author.as_deref())
    }

    /// Time of the newest target message, when known.
    pub fn target_time(&self) -> Option<&str> {
        self.target.last().and_then(|m| m.time.as_deref())
    }

    /// Messages in total (context + target).
    pub fn len(&self) -> usize {
        self.context.len() + self.target.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

static TIME_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(am|pm|yesterday|today|mon|tue|wed|thu|fri|sat|sun|monday|tuesday|wednesday|thursday|friday|saturday|sunday|jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec)\b\.?|上午|下午|凌晨|中午|晚上|早上|昨天|今天|星期[一二三四五六日天]|周[一二三四五六日天]|[年月日号]",
    )
    .expect("valid time regex")
});
static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,2}:\d{2}").expect("valid clock regex"));
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,4}[/.\-]\d{1,2}([/.\-]\d{1,4})?$").expect("valid date regex"));

/// A timestamp label such as `10:32 AM`, `下午 3:05`, `Yesterday 9:10`, `11/10 10:32`.
fn is_time(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 40 {
        return false;
    }
    if DATE.is_match(s) {
        return true;
    }
    if !CLOCK.is_match(s) {
        return false;
    }
    TIME_WORDS.replace_all(s, "").chars().all(|c| c.is_ascii_digit() || " \u{a0}:/.,-".contains(c))
}

/// UI labels inside a message element that are not message text.
const NOISE: &[&str] = &[
    "edited", "已编辑", "like", "reply", "回复", "react", "seen", "已读", "sent", "已发送", "delivered", "已送达",
    "more options", "更多选项", "see more", "查看更多", "see less", "show more", "收起",
];

fn is_noise(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    NOISE.contains(&l.as_str())
}

/// Own-message markers in a class attribute (lowercase), checked first.
const OWN_MARKERS: &[&str] =
    &["chatmymessage", "my-message", "mymessage", "own-message", "ownmessage", "message--mine", "is-mine", "self-message"];
/// Other-side message markers (only meaningful when no own marker matched).
const OTHER_MARKERS: &[&str] = &["chatmessage", "ui-chat__message", "message--other"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Own,
    Other,
}

fn marker(class: &str) -> Option<Marker> {
    let c = class.to_lowercase();
    if OWN_MARKERS.iter().any(|m| c.contains(m)) {
        Some(Marker::Own)
    } else if OTHER_MARKERS.iter().any(|m| c.contains(m)) {
        Some(Marker::Other)
    } else {
        None
    }
}

type Split = (Option<String>, Option<String>, String);

/// Author, time and body of one item. None when it has no text at all.
fn split_item(it: &RawItem) -> Option<Split> {
    let mut texts: Vec<String> = Vec::new();
    for t in &it.texts {
        let t = t.trim();
        if t.is_empty() || texts.iter().any(|k| k == t) {
            continue;
        }
        texts.push(t.to_string());
    }
    let slot = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let (mut author, mut time) = (slot(&it.author), slot(&it.time));
    let mut rest: &[String] = &texts;
    if author.is_some() || time.is_some() {
        // The reader found the parts: the texts are the body.
    } else if rest.len() >= 2 && !is_time(&rest[0]) && is_time(&rest[1]) {
        author = Some(rest[0].clone());
        time = Some(rest[1].clone());
        rest = &rest[2..];
    } else if rest.first().is_some_and(|t| is_time(t)) {
        time = Some(rest[0].clone());
        rest = &rest[1..];
    }
    let mut body: Vec<&str> = rest.iter().map(String::as_str).filter(|t| !is_noise(t)).collect();
    if texts.is_empty() {
        let name = it.name.trim();
        if !name.is_empty() {
            body.push(name);
        }
    }
    let text = body.join("\n");
    if text.trim().is_empty() {
        return None;
    }
    Some((author, time, text))
}

/// True when the item hugs the right edge of the list (an own chat bubble).
fn right_aligned(it: &RawItem, left: i32, right: i32) -> bool {
    let width = (right - left) as f64;
    if width <= 0.0 || it.right <= it.left {
        return false;
    }
    let gap_left = (it.left - left) as f64;
    let gap_right = (right - it.right) as f64;
    gap_left > gap_right + 0.15 * width
}

/// Parses raw items into messages and decides own vs other:
/// 1. class markers (Fluent `ChatMyMessage` / `ChatMessage`, ...) when any item
///    has one; then only a positive marker decides, and items without one are
///    of unknown side and left out;
/// 2. else alignment: right-aligned bubbles are own (a guess);
/// 3. else every message counts as the other side's (no evidence at all).
///
/// Only 1 is positive evidence (`trusted`); callers that must not mistake the
/// user's own text for the other side's fall back when it is not.
/// An other-side message without an author continues the last other-side
/// author, except when no side evidence exists at all.
pub fn parse_snapshot(snap: &ChatSnapshot) -> (Vec<Message>, OwnBy) {
    let parsed: Vec<(&RawItem, Split)> =
        snap.items.iter().filter_map(|it| split_item(it).map(|s| (it, s))).collect();
    let markers: Vec<Option<Marker>> = parsed.iter().map(|(it, _)| marker(&it.class)).collect();
    let aligned: Vec<bool> =
        parsed.iter().map(|(it, _)| right_aligned(it, snap.list_left, snap.list_right)).collect();

    let by = if markers.iter().any(Option::is_some) {
        OwnBy::Marker
    } else if aligned.iter().any(|x| *x) {
        OwnBy::Alignment
    } else {
        OwnBy::None
    };

    let mut out: Vec<Message> = Vec::with_capacity(parsed.len());
    let mut last_other_author: Option<String> = None;
    for (i, (_, (author, time, text))) in parsed.into_iter().enumerate() {
        let own = match by {
            OwnBy::Marker => match markers[i] {
                Some(Marker::Own) => true,
                Some(Marker::Other) => false,
                None => continue, // unknown side
            },
            OwnBy::Alignment => aligned[i],
            OwnBy::None => false,
        };
        let author = if own {
            None
        } else if by == OwnBy::None {
            author
        } else {
            let a = author.or_else(|| last_other_author.clone());
            if a.is_some() {
                last_other_author = a.clone();
            }
            a
        };
        out.push(Message { author, time, text, own });
    }
    (out, by)
}

/// True when the own/other decision rests on positive evidence (class markers).
pub fn trusted(by: OwnBy) -> bool {
    by == OwnBy::Marker
}

/// The newest contiguous block of messages not written by the user, plus up to
/// `MAX_MESSAGES` messages in total. None when there is no such message.
pub fn target_block(msgs: &[Message]) -> Option<Conversation> {
    let end = msgs.iter().rposition(|m| !m.own)?;
    let start = msgs[..end].iter().rposition(|m| m.own).map(|i| i + 1).unwrap_or(0);
    let mut target: Vec<Message> = msgs[start..=end].to_vec();
    if target.len() > MAX_MESSAGES {
        target.drain(..target.len() - MAX_MESSAGES);
    }
    let room = MAX_MESSAGES - target.len();
    let context = msgs[start.saturating_sub(room)..start].to_vec();
    Some(Conversation { target, context })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(texts: &[&str], class: &str, left: i32, right: i32) -> RawItem {
        RawItem {
            name: String::new(),
            texts: texts.iter().map(|s| s.to_string()).collect(),
            class: class.into(),
            left,
            right,
            ..Default::default()
        }
    }

    #[test]
    fn explicit_author_and_time_slots_win() {
        let mut it = item(&["Alice 已向你发送消息", "能周五上线吗"], "fui-ChatMessage", 0, 600);
        it.author = Some("Alice Wang".into());
        it.time = Some("10:32".into());
        let mut own = item(&["好的"], "fui-ChatMyMessage", 400, 1000);
        own.time = Some("10:33".into());
        let (m, _) = parse_snapshot(&snap(vec![it, own]));
        assert_eq!(m[0].author.as_deref(), Some("Alice Wang"));
        assert_eq!(m[0].time.as_deref(), Some("10:32"));
        assert_eq!(m[0].text, "Alice 已向你发送消息\n能周五上线吗");
        assert_eq!(m[1].time.as_deref(), Some("10:33"));
        assert_eq!(m[1].text, "好的");
    }

    fn msg(author: Option<&str>, text: &str, own: bool) -> Message {
        Message { author: author.map(str::to_string), time: None, text: text.into(), own }
    }

    fn snap(items: Vec<RawItem>) -> ChatSnapshot {
        ChatSnapshot { items, list_left: 0, list_right: 1000 }
    }

    #[test]
    fn author_time_and_body_are_split() {
        let s = snap(vec![item(&["Alice Wang", "10:32 AM", "这个需求周五前能上线吗？", "客户在催"], "", 0, 600)]);
        let (m, _) = parse_snapshot(&s);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].author.as_deref(), Some("Alice Wang"));
        assert_eq!(m[0].time.as_deref(), Some("10:32 AM"));
        assert_eq!(m[0].text, "这个需求周五前能上线吗？\n客户在催");
        assert!(!m[0].own);
    }

    #[test]
    fn noise_duplicates_and_empty_items_are_dropped() {
        let s = snap(vec![
            item(&["Bob", "下午 3:05", "已编辑", "Can you join the 3pm call?", "Can you join the 3pm call?", " "], "", 0, 600),
            item(&[" ", ""], "", 0, 600),
        ]);
        let (m, _) = parse_snapshot(&s);
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!(m[0].text, "Can you join the 3pm call?");
        assert_eq!(m[0].time.as_deref(), Some("下午 3:05"));
    }

    #[test]
    fn continuation_messages_inherit_the_author() {
        // Teams shows the name once for consecutive messages of one person.
        let s = snap(vec![
            item(&["Alice", "10:30", "在吗"], "fui-ChatMessage", 0, 600),
            item(&["10:31", "这个需求周五前能上线吗？"], "fui-ChatMessage", 0, 600),
        ]);
        let (m, _) = parse_snapshot(&s);
        assert_eq!(m[1].author.as_deref(), Some("Alice"));
        assert_eq!(m[1].time.as_deref(), Some("10:31"));
    }

    #[test]
    fn name_is_used_when_there_are_no_text_children() {
        let mut it = item(&[], "", 0, 600);
        it.name = "Please send the report".into();
        let (m, _) = parse_snapshot(&snap(vec![it]));
        assert_eq!(m[0].text, "Please send the report");
    }

    #[test]
    fn own_markers_in_the_class_decide_first() {
        // Fluent UI chat: fui-ChatMyMessage for own messages, fui-ChatMessage for others.
        // Alignment says the opposite here; markers win.
        let s = snap(vec![
            item(&["Alice", "10:30", "周五能上线吗"], "fui-ChatMessage", 400, 1000),
            item(&["10:31", "我看一下"], "fui-ChatMyMessage ___x", 0, 600),
        ]);
        let (m, by) = parse_snapshot(&s);
        assert_eq!(by, OwnBy::Marker);
        assert!(!m[0].own);
        assert!(m[1].own);
        assert_eq!(m[1].author, None, "own messages never inherit the other author");
    }

    #[test]
    fn with_markers_only_a_positive_other_marker_counts_as_the_other_side() {
        // The user's own reply lost its marker (markup change): it must not
        // become the "manager's" message, and it gets no inherited author.
        let s = snap(vec![
            item(&["王经理", "10:30", "周五能上线吗"], "fui-ChatMessage", 0, 600),
            item(&["10:31", "我看一下"], "some-new-class", 0, 1000),
        ]);
        let (m, by) = parse_snapshot(&s);
        assert_eq!(by, OwnBy::Marker);
        assert!(trusted(by));
        assert_eq!(m.len(), 1, "the unmarked item is unknown and left out: {m:?}");
        let c = target_block(&m).unwrap();
        assert_eq!(c.target_text(), "周五能上线吗");
        assert_eq!(c.target_author(), Some("王经理"));
    }

    #[test]
    fn without_markers_the_sides_are_untrusted_and_no_author_is_inherited() {
        // Full-width items (e.g. the ListItem fallback): the newest one may be the user's own.
        let s = snap(vec![
            item(&["王经理", "10:30", "周五能上线吗"], "", 0, 1000),
            item(&["10:31", "我看一下"], "", 0, 1000),
        ]);
        let (m, by) = parse_snapshot(&s);
        assert_eq!(by, OwnBy::None);
        assert!(!trusted(by), "callers must not trust these sides");
        assert_eq!(m[1].author, None, "unknown side: never labelled with the other author");
        // Alignment is a guess as well.
        assert!(!trusted(OwnBy::Alignment));
    }


    #[test]
    fn right_aligned_bubbles_are_own_without_markers_or_name() {
        let s = snap(vec![
            item(&["Alice", "10:30", "周五能上线吗"], "", 20, 620),
            item(&["10:31", "我看一下"], "", 500, 990),
            item(&["10:33", "客户在催"], "", 20, 500),
        ]);
        let (m, by) = parse_snapshot(&s);
        assert_eq!(by, OwnBy::Alignment);
        assert_eq!(m.iter().map(|x| x.own).collect::<Vec<_>>(), vec![false, true, false]);
        // The other side's continuation keeps the author seen before the own message.
        assert_eq!(m[2].author.as_deref(), Some("Alice"));
    }

    #[test]
    fn full_width_items_are_never_own() {
        // Channel posts span the list: nothing is right-aligned, nothing is own.
        let s = snap(vec![item(&["Alice", "10:30", "a"], "", 0, 1000), item(&["Bob", "10:31", "b"], "", 0, 1000)]);
        let (m, by) = parse_snapshot(&s);
        assert_eq!(by, OwnBy::None);
        assert!(m.iter().all(|x| !x.own));
    }

    #[test]
    fn target_is_the_newest_block_of_the_other_side() {
        let msgs = vec![
            msg(Some("Alice"), "早", false),
            msg(None, "早", true),
            msg(Some("Alice"), "这个需求周五前能上线吗？", false),
            msg(Some("Alice"), "客户在催", false),
        ];
        let c = target_block(&msgs).unwrap();
        assert_eq!(c.target.len(), 2);
        assert_eq!(c.target_text(), "这个需求周五前能上线吗？\n客户在催");
        assert_eq!(c.context.len(), 2);
        assert_eq!(c.target_author(), Some("Alice"));
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn trailing_own_messages_are_skipped() {
        let msgs = vec![
            msg(Some("Alice"), "Can you join the 3pm call?", false),
            msg(None, "let me check", true),
            msg(None, "one sec", true),
        ];
        let c = target_block(&msgs).unwrap();
        assert_eq!(c.target_text(), "Can you join the 3pm call?");
        assert!(c.context.is_empty(), "own messages after the target are not context");
    }

    #[test]
    fn no_other_message_means_no_target() {
        assert!(target_block(&[]).is_none());
        assert!(target_block(&[msg(None, "hi", true)]).is_none());
    }

    #[test]
    fn at_most_twelve_messages_are_kept() {
        let mut msgs: Vec<Message> = (0..30).map(|i| msg(Some("A"), &format!("m{i}"), i % 2 == 0)).collect();
        msgs.push(msg(Some("A"), "last", false));
        let c = target_block(&msgs).unwrap();
        assert_eq!(c.len(), MAX_MESSAGES);
        assert_eq!(c.target_text(), "m29\nlast");
        assert_eq!(c.context.last().unwrap().text, "m28");
    }

    #[test]
    fn a_long_target_block_is_capped_to_its_newest_messages() {
        let msgs: Vec<Message> = (0..20).map(|i| msg(Some("A"), &format!("m{i}"), false)).collect();
        let c = target_block(&msgs).unwrap();
        assert_eq!(c.len(), MAX_MESSAGES);
        assert!(c.context.is_empty());
        assert_eq!(c.target.last().unwrap().text, "m19");
    }

    #[test]
    fn selection_is_one_message_without_context() {
        let c = Conversation::from_selection("  Can you join the 3pm call?\r\n").unwrap();
        assert_eq!(c.target_text(), "Can you join the 3pm call?");
        assert!(c.context.is_empty());
        assert_eq!(c.target_author(), None);
        assert!(Conversation::from_selection(" \n ").is_none());
    }
}
