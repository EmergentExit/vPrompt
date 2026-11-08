//! Manual-edit sync between the clean and structured panes.
//!
//! A word-level substitution diff is mapped onto the other pane. When the edit
//! is structural (words added/removed/reordered, or no target for a changed
//! word) the clean edit asks the caller to re-run the structuring pass instead.

use crate::check::output::{Ref, StructOut};

/// A substitution sync may change at most this share of word tokens (at least
/// one); more changes count as structural (words added/removed/reordered).
const MAX_SUB_SHARE: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tok {
    text: String,
    start: usize,
    end: usize,
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// Word tokens: ASCII alphanumeric runs (with `_`) and one token per CJK
/// character. Punctuation and whitespace separate tokens.
fn tokens(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let c = text[i..].chars().next().expect("in range");
        if is_word_char(c) {
            let start = i;
            i += c.len_utf8();
            while i < text.len() {
                let d = text[i..].chars().next().expect("in range");
                if !is_word_char(d) {
                    break;
                }
                i += d.len_utf8();
            }
            out.push(Tok { text: text[start..i].to_string(), start, end: i });
        } else if is_cjk(c) {
            out.push(Tok { text: c.to_string(), start: i, end: i + c.len_utf8() });
            i += c.len_utf8();
        } else {
            i += c.len_utf8();
        }
    }
    out
}

/// One word/character-span replacement from the clean edit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SubEdit {
    from: String,
    to: String,
    /// Byte offset of the changed span in the old text.
    start: usize,
}

/// Boundary-safe occurrences of `needle` in `hay`. Word boundaries only apply
/// when the needle starts/ends with an ASCII word character.
fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let first = needle.chars().next().expect("non-empty");
    let last = needle.chars().last().expect("non-empty");
    let mut out = Vec::new();
    let mut from = 0;
    while from < hay.len() {
        let Some(k) = hay[from..].find(needle) else { break };
        let pos = from + k;
        let before = hay[..pos].chars().next_back();
        let after = hay[pos + needle.len()..].chars().next();
        let start_ok = !is_word_char(first) || before.map_or(true, |c| !is_word_char(c));
        let end_ok = !is_word_char(last) || after.map_or(true, |c| !is_word_char(c));
        if start_ok && end_ok {
            out.push(pos);
        }
        from = pos + needle.len().max(1);
    }
    out
}

/// The edits when `old` -> `new` is substitutions only (same token count, at
/// most ~20% of the words changed). None means structural. Contiguous changed
/// characters are grouped into one span (the CJK "登录" -> "注册" case).
fn substitutions(old: &str, new: &str) -> Option<Vec<SubEdit>> {
    let a = tokens(old);
    let b = tokens(new);
    if a.len() != b.len() {
        return None;
    }
    let mut edits: Vec<SubEdit> = Vec::new();
    let mut i = 0;
    while i < a.len() {
        if a[i].text == b[i].text {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        while j < a.len()
            && a[j].text != b[j].text
            && a[j].start == a[j - 1].end
            && b[j].start == b[j - 1].end
        {
            j += 1;
        }
        edits.push(SubEdit {
            from: old[a[start].start..a[j - 1].end].to_string(),
            to: new[b[start].start..b[j - 1].end].to_string(),
            start: a[start].start,
        });
        i = j;
    }
    // Repeating the same replacement (a name used twice) counts once.
    let unique: std::collections::HashSet<(&str, &str)> =
        edits.iter().map(|e| (e.from.as_str(), e.to.as_str())).collect();
    let allowed = (a.len() / MAX_SUB_SHARE).max(1);
    if unique.len() > allowed {
        return None;
    }
    Some(edits)
}

/// Applies the substitutions from `old` -> `new` to `target`, at the same
/// ordinal occurrence(s). Some with the new target; None when the diff is
/// structural, a changed word has no target, or the occurrence counts differ
/// (the caller re-runs the structuring pass).
pub fn apply_substitutions(old: &str, new: &str, target: &str) -> Option<String> {
    let edits = substitutions(old, new)?;
    if edits.is_empty() {
        return Some(target.to_string());
    }
    let mut plans: Vec<(usize, usize, String)> = Vec::new();
    for e in &edits {
        let old_matches = find_all(old, &e.from);
        if old_matches.is_empty() {
            return None;
        }
        // Which occurrence (0-based) of this text the edit changed.
        let ordinal = old_matches.iter().filter(|p| **p < e.start).count();
        let target_matches = find_all(target, &e.from);
        // A different occurrence count means the positional mapping is unsafe.
        if target_matches.len() != old_matches.len() {
            return None;
        }
        let off = *target_matches.get(ordinal)?;
        plans.push((off, e.from.len(), e.to.clone()));
    }
    plans.sort_by_key(|(off, _, _)| *off);
    let mut out = String::with_capacity(target.len());
    let mut last = 0;
    for (off, len, to) in plans {
        if off < last {
            return None; // overlapping edits: not safe to map
        }
        out.push_str(&target[last..off]);
        out.push_str(&to);
        last = off + len;
    }
    out.push_str(&target[last..]);
    Some(out)
}

/// Result of confirming an edit in the clean pane.
#[derive(Debug, Clone, PartialEq)]
pub enum CleanSync {
    /// The same words were replaced in the structured pane (and matching refs).
    Substituted { structured: String, refs: Vec<Ref> },
    /// Structural edit: re-run the structuring pass with the edited clean.
    Regenerate,
}

/// Result of confirming an edit in the structured pane.
#[derive(Debug, Clone, PartialEq)]
pub enum StructuredSync {
    /// The matching substitutions were applied to the clean pane.
    Substituted(String),
    /// Nothing matched: keep clean as is and show the quiet note.
    Unmappable,
}

pub fn sync_after_clean_edit(old_clean: &str, new_clean: &str, out: &StructOut) -> CleanSync {
    if old_clean.trim() == new_clean.trim() {
        return CleanSync::Substituted { structured: out.structured.clone(), refs: out.refs.clone() };
    }
    match apply_substitutions(old_clean, new_clean, &out.structured) {
        Some(structured) => {
            let refs = out
                .refs
                .iter()
                .map(|r| Ref {
                    source: r.source,
                    text: apply_substitutions(old_clean, new_clean, &r.text).unwrap_or_else(|| r.text.clone()),
                })
                .collect();
            CleanSync::Substituted { structured, refs }
        }
        None => CleanSync::Regenerate,
    }
}

pub fn sync_after_structured_edit(old_structured: &str, new_structured: &str, clean: &str) -> StructuredSync {
    if old_structured.trim() == new_structured.trim() {
        return StructuredSync::Substituted(clean.to_string());
    }
    match apply_substitutions(old_structured, new_structured, clean) {
        Some(c) => StructuredSync::Substituted(c),
        None => StructuredSync::Unmappable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::output::{Fallback, RefSource};

    fn out(clean: &str, structured: &str, refs: Vec<Ref>) -> StructOut {
        StructOut {
            clean: clean.into(),
            structured: structured.into(),
            template: "task".into(),
            refs,
            fallback: None::<Fallback>,
            additions: vec![],
            drops: vec![],
            suspect: false,
            false_start: false,
        }
    }

    #[test]
    fn substitution_is_applied_to_the_target() {
        assert_eq!(
            apply_substitutions("把 foo 函数改名", "把 bar 函数改名", "## 任务\n把 `foo` 函数改名"),
            Some("## 任务\n把 `bar` 函数改名".to_string())
        );
        // Multiple occurrences are all replaced.
        assert_eq!(
            apply_substitutions("foo 和 foo", "bar 和 bar", "foo / foo"),
            Some("bar / bar".to_string())
        );
        // Identical texts are a no-op.
        assert_eq!(apply_substitutions("a b", "a b", "x"), Some("x".to_string()));
    }

    #[test]
    fn only_the_edited_occurrence_is_replaced() {
        assert_eq!(
            apply_substitutions("foo 和 foo", "foo 和 bar", "foo / foo"),
            Some("foo / bar".to_string())
        );
        // Ordinal mismatch (one occurrence edited, two in the target) is unsafe.
        assert_eq!(apply_substitutions("foo 和 bar", "baz 和 bar", "foo / foo"), None);
    }

    #[test]
    fn cjk_contiguous_name_is_one_span() {
        assert_eq!(
            apply_substitutions("用登录页", "用注册页", "进入登录页"),
            Some("进入注册页".to_string())
        );
        // Two target occurrences for one old occurrence: regenerate.
        assert_eq!(apply_substitutions("用登录页", "用注册页", "登录页和登录页"), None);
    }

    #[test]
    fn structural_or_unmappable_edits_return_none() {
        // Words added: structural.
        assert_eq!(apply_substitutions("把 foo 改名", "把 foo 立刻改名", "foo"), None);
        // Reordered: structural.
        assert_eq!(apply_substitutions("alpha beta", "beta alpha", "alpha beta"), None);
        // Substitution with no target in the other pane.
        assert_eq!(apply_substitutions("把 foo 改名", "把 bar 改名", "什么都不改"), None);
        // Too many words changed for a substitution sync.
        assert_eq!(apply_substitutions("a b c d", "w x c d", "w x c d"), None);
    }

    #[test]
    fn clean_edit_substitutes_structured_and_matching_refs() {
        let o = out(
            "用 LoginForm 组件",
            "## 任务\n用 LoginForm 组件",
            vec![
                Ref { source: RefSource::Agent, text: "LoginForm 需要登录态".into() },
                Ref { source: RefSource::Terminal, text: "npm ERR! E404".into() },
            ],
        );
        match sync_after_clean_edit("用 LoginForm 组件", "用 LoginPage 组件", &o) {
            CleanSync::Substituted { structured, refs } => {
                assert!(structured.contains("LoginPage"), "{structured}");
                assert!(!structured.contains("LoginForm"), "{structured}");
                assert_eq!(refs[0].text, "LoginPage 需要登录态");
                // No matching text: the ref is kept untouched.
                assert_eq!(refs[1].text, "npm ERR! E404");
            }
            CleanSync::Regenerate => panic!("expected substitutions"),
        }
        // The structured pane has two occurrences for one edited word: the
        // positional mapping is unsafe, so regenerate.
        let o = out("用 LoginForm 组件", "用 LoginForm 组件\nLoginForm.vue", vec![]);
        assert_eq!(
            sync_after_clean_edit("用 LoginForm 组件", "用 LoginPage 组件", &o),
            CleanSync::Regenerate
        );
    }

    #[test]
    fn clean_edit_structural_asks_for_regeneration() {
        let o = out("把 foo 改名", "## 任务\n把 `foo` 改名", vec![]);
        assert_eq!(
            sync_after_clean_edit("把 foo 改名", "把 foo 改名并补测试", &o),
            CleanSync::Regenerate
        );
        // Same tokens but no target in structured (the name was not used there).
        let o = out("用 LoginForm", "## 任务\n修一下", vec![]);
        assert_eq!(sync_after_clean_edit("用 LoginForm", "用 LoginPage", &o), CleanSync::Regenerate);
    }

    #[test]
    fn structured_edit_syncs_clean_or_reports_unmappable() {
        let clean = "用 LoginForm 组件登录";
        assert_eq!(
            sync_after_structured_edit("## 任务\n用 LoginForm 组件\n## 要求\n跑测试", "## 任务\n用 LoginPage 组件\n## 要求\n跑测试", clean),
            StructuredSync::Substituted("用 LoginPage 组件登录".into())
        );
        assert_eq!(
            sync_after_structured_edit("## 任务\n补测试", "## 任务\n补单元测试", clean),
            StructuredSync::Unmappable
        );
    }
}
