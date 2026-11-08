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

/// The differing word positions when `old` -> `new` is substitutions only
/// (same token count, at most ~20% of the words changed). None means the edit
/// is structural (words added/removed/reordered).
fn substitutions(old: &str, new: &str) -> Option<Vec<(String, String)>> {
    let a = tokens(old);
    let b = tokens(new);
    if a.len() != b.len() {
        return None;
    }
    let subs: Vec<(String, String)> = a
        .iter()
        .zip(&b)
        .filter(|(x, y)| x.text != y.text)
        .map(|(x, y)| (x.text.clone(), y.text.clone()))
        .collect();
    // Repeating the same replacement (a name used twice) counts once.
    let unique: std::collections::HashSet<&(String, String)> = subs.iter().collect();
    let allowed = (a.len() / MAX_SUB_SHARE).max(1);
    if unique.len() > allowed {
        return None;
    }
    Some(subs)
}

/// Applies the word substitutions from `old` -> `new` to `target`. Some with
/// the new target when every changed word was found there, None when the diff
/// is structural or a changed word has no target (the caller regenerates).
pub fn apply_substitutions(old: &str, new: &str, target: &str) -> Option<String> {
    let subs = substitutions(old, new)?;
    if subs.is_empty() {
        return Some(target.to_string());
    }
    // One entry per replaced word; a name used twice must only be found once.
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for (from, to) in &subs {
        if !pairs.iter().any(|(f, _)| *f == from.as_str()) {
            pairs.push((from.as_str(), to.as_str()));
        }
    }
    let mut hits = vec![false; pairs.len()];
    let mut out = String::with_capacity(target.len());
    let mut last = 0;
    for t in tokens(target) {
        out.push_str(&target[last..t.start]);
        match pairs.iter().enumerate().find(|(_, (from, _))| *from == t.text) {
            Some((i, (_, to))) => {
                hits[i] = true;
                out.push_str(to);
            }
            None => out.push_str(&t.text),
        }
        last = t.end;
    }
    out.push_str(&target[last..]);
    hits.iter().all(|h| *h).then_some(out)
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
            "## 任务\n用 LoginForm 组件\n## 涉及文件\nLoginForm.vue",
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
