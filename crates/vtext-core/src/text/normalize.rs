//! Shared text normalization for scoring and ratio checks.
//!
//! Port of asr-bench `asrbench/normalize.py`: one rule set for all models and runs.

use unicode_general_category::{GeneralCategory as G, get_general_category};
use unicode_normalization::UnicodeNormalization;

use super::t2s::t2s;

/// Python `str.isspace` / regex `\s` (Rust's `is_whitespace` plus the C0 separators).
pub(crate) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

fn is_keep_inner(c: char) -> bool {
    matches!(c, '.' | '_' | '/' | '-')
}

fn is_lower_alnum(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// Unicode category P* or S*.
fn is_punct(c: char) -> bool {
    matches!(
        get_general_category(c),
        G::ConnectorPunctuation
            | G::DashPunctuation
            | G::OpenPunctuation
            | G::ClosePunctuation
            | G::InitialPunctuation
            | G::FinalPunctuation
            | G::OtherPunctuation
            | G::MathSymbol
            | G::CurrencySymbol
            | G::ModifierSymbol
            | G::OtherSymbol
    )
}

/// Replace an ASCII filler by a space unless it sits inside a word or a dotted/dashed identifier
/// (`foo.er`, `er.bar`). Python: `(?<![a-z0-9])(?<![a-z0-9][._/\-])F(?![a-z0-9])(?![._/\-][a-z0-9])`.
fn remove_ascii_filler(chars: &[char], f: &[char]) -> Vec<char> {
    let n = chars.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if chars[i..].starts_with(f) {
            let e = i + f.len();
            let before_ok = (i == 0 || !is_lower_alnum(chars[i - 1]))
                && !(i >= 2 && is_keep_inner(chars[i - 1]) && is_lower_alnum(chars[i - 2]));
            let after_ok = (e >= n || !is_lower_alnum(chars[e]))
                && !(e + 1 < n && is_keep_inner(chars[e]) && is_lower_alnum(chars[e + 1]));
            if before_ok && after_ok {
                out.push(' ');
                i = e;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn normalize(text: &str, fillers: &[&str]) -> String {
    let text: String = text.replace('`', "");
    let text: String = text.nfkc().collect();
    let mut text = t2s(&text).to_lowercase();

    let mut fs: Vec<String> = fillers.iter().filter(|f| !f.is_empty()).map(|f| f.to_lowercase()).collect();
    fs.sort();
    fs.dedup();
    fs.sort_by_key(|f| std::cmp::Reverse(f.chars().count()));
    for f in &fs {
        if f.is_ascii() {
            let fc: Vec<char> = f.chars().collect();
            let chars: Vec<char> = text.chars().collect();
            text = remove_ascii_filler(&chars, &fc).into_iter().collect();
        } else {
            text = text.replace(f.as_str(), " ");
        }
    }

    // Keep . _ / - that sit between [a-z0-9] chars; every other punctuation/symbol becomes a space.
    let chars: Vec<char> = text.chars().collect();
    let mapped: String = chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let inner = is_keep_inner(c)
                && i > 0
                && is_lower_alnum(chars[i - 1])
                && chars.get(i + 1).is_some_and(|&n| is_lower_alnum(n));
            if inner || !is_punct(c) { c } else { ' ' }
        })
        .collect();

    let mut out = String::with_capacity(mapped.len());
    for w in mapped.split(is_py_space).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn is_ascii_token_char(c: char) -> bool {
    is_lower_alnum(c) || is_keep_inner(c)
}

/// CJK chars become one token each; ASCII runs stay whole words.
pub fn tokenize(normalized: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut run = String::new();
    for c in normalized.chars() {
        if is_ascii_token_char(c) {
            run.push(c);
            continue;
        }
        if !run.is_empty() {
            out.push(std::mem::take(&mut run));
        }
        if is_cjk(c) {
            out.push(c.to_string());
        }
    }
    if !run.is_empty() {
        out.push(run);
    }
    out
}
