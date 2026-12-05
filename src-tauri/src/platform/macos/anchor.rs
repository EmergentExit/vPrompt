//! Where the text caret (else the focused input) is on macOS, through the
//! Accessibility API, for placing the overlay next to it. AX coordinates are
//! global points with the origin at the top-left of the main screen (y down);
//! the macOS placement code works in the same system.

use super::{ax, focus, permissions, text_field};
use crate::platform::{Anchor, InputAnchor, ScreenRect};

/// (x, y, width, height), AX points.
type Rect = (f64, f64, f64, f64);

/// Where the caret sits on a character rect from `AXBoundsForRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    /// The empty range at the caret, or the character after the caret.
    Left,
    /// The character before the caret.
    Right,
    /// The character before the caret is a line break: the caret starts the next line.
    NextLine,
}

/// A rect this tall is not a line of text (some apps answer the whole field).
const MAX_LINE_H: f64 = 200.0;
/// Slack around the field when checking that a caret lies in it, points.
const SLACK: f64 = 4.0;

/// The caret from one `AXBoundsForRange` rect. None for a rect without the
/// height of a line, or one outside the focused field (`field`, when known).
pub(crate) fn caret_of(r: Rect, edge: Edge, field: Option<Rect>) -> Option<Anchor> {
    let (x, y, w, h) = r;
    if !(1.0..MAX_LINE_H).contains(&h) {
        return None;
    }
    let inside = field.is_none_or(|(fx, fy, fw, fh)| {
        x >= fx - SLACK && x <= fx + fw + SLACK && y >= fy - SLACK && y <= fy + fh + SLACK
    });
    if !inside {
        return None;
    }
    let (cx, cy) = match edge {
        Edge::Left => (x, y),
        Edge::Right => (x + w, y),
        Edge::NextLine => (field.map_or(x, |f| f.0), y + h),
    };
    Some(Anchor::Caret { x: cx.round() as i32, y: cy.round() as i32, h: h.round() as u32 })
}

/// The focused input's bounds, when it has a size.
pub(crate) fn field_from(frame: Rect) -> Option<Anchor> {
    let (x, y, w, h) = frame;
    (w >= 1.0 && h >= 1.0).then(|| {
        Anchor::Field(ScreenRect { x: x.round() as i32, y: y.round() as i32, w: w.round() as u32, h: h.round() as u32 })
    })
}

/// What `AXBoundsForRange` gave around the caret.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CaretRects {
    /// The character before the caret, and whether it is a line break (None: unknown).
    pub before: Option<(Rect, Option<bool>)>,
    /// The character after the caret.
    pub after: Option<Rect>,
    /// The empty range at the caret.
    pub empty: Option<Rect>,
}

/// The caret from the rects around it. Character rects come first, since
/// TextEdit answers the empty range one line too high: the right edge of the
/// character before, else the left edge of the one after. After a line break,
/// the character after, else the start of the line below the break. The empty
/// range only as a last resort.
pub(crate) fn caret_from(c: &CaretRects, field: Option<Rect>) -> Option<Anchor> {
    let before = |edge| c.before.and_then(|(r, _)| caret_of(r, edge, field));
    let after = || c.after.and_then(|r| caret_of(r, Edge::Left, field));
    let empty = || c.empty.and_then(|r| caret_of(r, Edge::Left, field));
    match c.before.and_then(|(_, line_break)| line_break) {
        Some(false) => before(Edge::Right).or_else(after).or_else(empty),
        Some(true) => after().or_else(|| before(Edge::NextLine)).or_else(empty),
        None => after().or_else(empty),
    }
}

fn is_line_break(s: &str) -> bool {
    matches!(s, "\n" | "\r" | "\r\n" | "\u{2028}" | "\u{2029}")
}

/// The caret at UTF-16 offset `loc`.
fn caret_at(el: &ax::AxElement, loc: usize, field: Option<Rect>) -> Option<Anchor> {
    let rect = |range| ax::bounds_for_range(el, range);
    let before = loc.checked_sub(1).and_then(|p| {
        let kind = ax::string_for_range(el, (p, 1)).map(|s| is_line_break(&s));
        rect((p, 1)).map(|r| (r, kind))
    });
    caret_from(&CaretRects { before, after: rect((loc, 1)), empty: rect((loc, 0)) }, field)
}

/// The system-wide focused element, in the frontmost app and not a password
/// field: its caret, else its bounds when it is editable. The caller decides
/// whether the bounds are a useful anchor (`platform::field_is_useful`).
pub struct MacAnchor;

impl InputAnchor for MacAnchor {
    fn anchor(&self) -> Option<Anchor> {
        if !permissions::accessibility_trusted() {
            return None;
        }
        let pid = focus::frontmost_pid()?;
        let el = text_field::focused_of(pid)?;
        if ax::pid_of(&el) != Some(pid) || text_field::is_password(&el) {
            return None;
        }
        let frame = ax::frame(&el);
        let caret = ax::range_attr(&el, "AXSelectedTextRange").and_then(|(loc, _)| caret_at(&el, loc, frame));
        caret.or_else(|| frame.filter(|_| ax::is_settable(&el, "AXValue")).and_then(field_from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIELD: Rect = (50.0, 150.0, 500.0, 300.0);

    #[test]
    fn caret_at_the_left_or_right_edge_of_a_character() {
        // The empty range at the caret (zero width) or the character after it.
        assert_eq!(caret_of((100.4, 200.6, 0.0, 17.0), Edge::Left, Some(FIELD)), Some(Anchor::Caret { x: 100, y: 201, h: 17 }));
        assert_eq!(caret_of((100.0, 200.0, 9.0, 17.0), Edge::Left, Some(FIELD)), Some(Anchor::Caret { x: 100, y: 200, h: 17 }));
        // The character before it.
        assert_eq!(caret_of((100.0, 200.0, 9.0, 17.0), Edge::Right, Some(FIELD)), Some(Anchor::Caret { x: 109, y: 200, h: 17 }));
    }

    #[test]
    fn after_a_line_break_the_caret_starts_the_next_line() {
        assert_eq!(caret_of((300.0, 200.0, 9.0, 17.0), Edge::NextLine, Some(FIELD)), Some(Anchor::Caret { x: 50, y: 217, h: 17 }));
        // Without the field's bounds only the line is known.
        assert_eq!(caret_of((300.0, 200.0, 9.0, 17.0), Edge::NextLine, None), Some(Anchor::Caret { x: 300, y: 217, h: 17 }));
    }

    #[test]
    fn empty_tall_or_stray_rects_are_no_caret() {
        // No height: what apps answer for an empty range they cannot place.
        assert_eq!(caret_of((100.0, 200.0, 0.0, 0.0), Edge::Left, Some(FIELD)), None);
        assert_eq!(caret_of((0.0, 0.0, 0.0, 0.0), Edge::Left, None), None);
        // The whole field instead of a line.
        assert_eq!(caret_of((50.0, 150.0, 500.0, 300.0), Edge::Left, Some(FIELD)), None);
        // Outside the field (beyond a few points of slack).
        assert_eq!(caret_of((0.0, 0.0, 0.0, 17.0), Edge::Left, Some(FIELD)), None);
        assert_eq!(caret_of((560.0, 200.0, 0.0, 17.0), Edge::Left, Some(FIELD)), None);
        assert_eq!(caret_of((47.0, 148.0, 0.0, 17.0), Edge::Left, Some(FIELD)), Some(Anchor::Caret { x: 47, y: 148, h: 17 }));
        // Without the field's bounds any line-high rect counts, also left of the main screen.
        assert_eq!(caret_of((-900.0, 40.0, 0.0, 17.0), Edge::Left, None), Some(Anchor::Caret { x: -900, y: 40, h: 17 }));
    }

    // Measured in TextEdit (a 13 pt line, the text area at (79, 80)): line 1 is
    // "Hello vPrompt probe line one.\n", line 2 "第二行…。\n". The empty range
    // is always answered one line too high.
    const TEXTEDIT: Rect = (79.0, 80.0, 646.0, 390.0);

    #[test]
    fn character_rects_win_over_the_empty_range() {
        // Middle of line 2: right edge of the character before.
        let mid = CaretRects {
            before: Some(((128.0, 93.0, 11.0, 13.0), Some(false))),
            after: Some((139.0, 93.0, 11.0, 13.0)),
            empty: Some((139.0, 80.0, 0.0, 13.0)),
        };
        assert_eq!(caret_from(&mid, Some(TEXTEDIT)), Some(Anchor::Caret { x: 139, y: 93, h: 13 }));
        // Start of the text: no character before.
        let start = CaretRects { before: None, after: Some((84.0, 80.0, 6.6, 13.0)), empty: Some((84.0, 67.0, 0.0, 13.0)) };
        assert_eq!(caret_from(&start, Some(TEXTEDIT)), Some(Anchor::Caret { x: 84, y: 80, h: 13 }));
    }

    #[test]
    fn after_a_line_break_the_next_character_or_the_next_line() {
        // Start of line 2: the character after the line break.
        let line2 = CaretRects {
            before: Some(((276.0, 80.0, 443.9, 13.0), Some(true))),
            after: Some((84.0, 93.0, 11.0, 13.0)),
            empty: Some((84.0, 80.0, 0.0, 13.0)),
        };
        assert_eq!(caret_from(&line2, Some(TEXTEDIT)), Some(Anchor::Caret { x: 84, y: 93, h: 13 }));
        // The empty last line: nothing after, so the line below the break.
        let end = CaretRects {
            before: Some(((249.0, 93.0, 471.0, 13.0), Some(true))),
            after: None,
            empty: Some((84.0, 93.0, 0.0, 13.0)),
        };
        assert_eq!(caret_from(&end, Some(TEXTEDIT)), Some(Anchor::Caret { x: 79, y: 106, h: 13 }));
    }

    #[test]
    fn unknown_or_unusable_rects_fall_through() {
        // The character before cannot be told from a line break: after, then empty.
        let unknown = CaretRects {
            before: Some(((276.0, 80.0, 443.9, 13.0), None)),
            after: None,
            empty: Some((300.0, 93.0, 0.0, 13.0)),
        };
        assert_eq!(caret_from(&unknown, Some(TEXTEDIT)), Some(Anchor::Caret { x: 300, y: 93, h: 13 }));
        // An app that only places the empty range.
        let empty_only = CaretRects { before: None, after: None, empty: Some((84.0, 93.0, 0.0, 13.0)) };
        assert_eq!(caret_from(&empty_only, None), Some(Anchor::Caret { x: 84, y: 93, h: 13 }));
        // Nothing usable.
        let none = CaretRects { before: Some(((0.0, 0.0, 0.0, 0.0), Some(false))), after: None, empty: Some((0.0, 0.0, 0.0, 0.0)) };
        assert_eq!(caret_from(&none, Some(TEXTEDIT)), None);
        assert_eq!(caret_from(&CaretRects::default(), None), None);
    }

    #[test]
    fn a_field_needs_a_size() {
        assert_eq!(field_from((10.2, 20.7, 300.0, 24.0)), Some(Anchor::Field(ScreenRect { x: 10, y: 21, w: 300, h: 24 })));
        assert_eq!(field_from((-1200.0, -300.0, 300.0, 24.0)), Some(Anchor::Field(ScreenRect { x: -1200, y: -300, w: 300, h: 24 })));
        assert_eq!(field_from((10.0, 20.0, 0.0, 24.0)), None);
        assert_eq!(field_from((10.0, 20.0, 300.0, 0.0)), None);
    }
}
