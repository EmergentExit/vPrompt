//! Finding the text vPrompt typed into a field again, in UTF-16 offsets (what
//! UI Automation counts in).

/// Longer fields are treated as unreadable: reading a whole book through UI
/// Automation is too slow to happen behind a keystroke.
pub const MAX_FIELD_CHARS: usize = 200_000;

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// UTF-16 offset of char index `chars` in `s` (clamped to the end).
pub fn utf16_offset(s: &str, chars: usize) -> usize {
    s.chars().take(chars).map(char::len_utf16).sum()
}

pub fn readable(text: &str) -> bool {
    text.chars().count() <= MAX_FIELD_CHARS
}

/// The UTF-16 range [start, end) of `needle` in `hay`: the occurrence starting
/// at `hint` when one does, else the only occurrence; None when absent or
/// ambiguous.
pub fn locate(hay: &str, needle: &str, hint: usize) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    let n = utf16_len(needle);
    let mut found: Option<(usize, usize)> = None;
    let mut at = 0;
    for (byte, _) in hay.match_indices(needle) {
        let start = utf16_offset(hay, hay[..byte].chars().count());
        if start == hint {
            return Some((start, start + n));
        }
        if found.is_none() {
            found = Some((start, start + n));
        } else if found != Some((start, start + n)) {
            found = None; // a second, different occurrence: ambiguous from here on
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_count_surrogate_pairs() {
        assert_eq!(utf16_len("ab中文"), 4);
        assert_eq!(utf16_len("😀"), 2);
        assert_eq!(utf16_offset("a😀b", 2), 3);
        assert_eq!(utf16_offset("a😀b", 3), 4);
    }

    #[test]
    fn locate_prefers_the_hinted_occurrence() {
        assert_eq!(locate("fix fix", "fix", 0), Some((0, 3)));
        assert_eq!(locate("fix fix", "fix", 4), Some((4, 7)));
    }

    #[test]
    fn locate_refuses_an_ambiguous_match_without_a_hint() {
        // Two occurrences, none at the hint: refuse rather than guess.
        assert_eq!(locate("fix fix", "fix", 1), None);
        // The hint names the second occurrence exactly.
        assert_eq!(locate("中文 中文", "中文", 3), Some((3, 5)));
        assert_eq!(locate("abc", "中文", 0), None);
    }

    #[test]
    fn a_field_over_the_cap_is_not_readable() {
        assert!(readable(&"字".repeat(MAX_FIELD_CHARS)));
        assert!(!readable(&"字".repeat(MAX_FIELD_CHARS + 1)));
    }
}
