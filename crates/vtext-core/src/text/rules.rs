//! Rule-based fixes for symbols read aloud ("pipeline点py" -> "pipeline.py").
//!
//! Port of asr-bench `asrbench/correct/rules.py`. Only general speaking habits belong here.
//! Rust `regex` has no look-around, so each `(?<=X)...(?=Y)` rule is an explicit scan over
//! the characters; look-around always inspects the text as it was before the rule ran.

use super::normalize::is_py_space;

fn ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn cn_digit(c: char) -> Option<char> {
    "零一二三四五六七八九".chars().position(|d| d == c).map(|i| char::from(b'0' + i as u8))
}

/// Python `re.sub(rf"(?<={A})\s*({alts})\s*(?={after})", repl, t)`.
fn sub_between(chars: &[char], alts: &[&str], after: impl Fn(char) -> bool, repl: char) -> Vec<char> {
    let n = chars.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if i > 0 && ascii_alnum(chars[i - 1]) {
            let mut j = i;
            while j < n && is_py_space(chars[j]) {
                j += 1;
            }
            let mut matched = None;
            for alt in alts {
                let a: Vec<char> = alt.chars().collect();
                if chars[j..].starts_with(&a) {
                    let mut k = j + a.len();
                    while k < n && is_py_space(chars[k]) {
                        k += 1;
                    }
                    if k < n && after(chars[k]) {
                        matched = Some(k);
                        break;
                    }
                }
            }
            if let Some(k) = matched {
                out.push(repl);
                i = k;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Python `\w`: Unicode alphanumerics and underscore.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `(?<=[-.vV])([零-九])` -> digit.
fn digits_after_marker(chars: &[char]) -> Vec<char> {
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| match cn_digit(c) {
            Some(d) if i > 0 && matches!(chars[i - 1], '-' | '.' | 'v' | 'V') => d,
            _ => c,
        })
        .collect()
}

/// `\b(?:[A-Za-z] ){1,}[A-Za-z]\b` -> spaces removed ("U T F" -> "UTF").
fn join_spaced_letters(chars: &[char]) -> Vec<char> {
    let n = chars.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if chars[i].is_ascii_alphabetic() && (i == 0 || !is_word(chars[i - 1])) {
            // letters at i, i+2, i+4, ... separated by single spaces
            let mut letters = vec![i];
            loop {
                let last = *letters.last().unwrap();
                let spaced = chars.get(last + 1) == Some(&' ');
                if spaced && chars.get(last + 2).is_some_and(|c| c.is_ascii_alphabetic()) {
                    letters.push(last + 2);
                } else {
                    break;
                }
            }
            // greedy first, then back off until the closing \b holds
            let found = (2..=letters.len()).rev().find(|&count| {
                let last = letters[count - 1];
                chars.get(last + 1).is_none_or(|&c| !is_word(c))
            });
            if let Some(count) = found {
                out.extend(letters[..count].iter().map(|&k| chars[k]));
                i = letters[count - 1] + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn spoken_fix(t: &str) -> String {
    let mut c: Vec<char> = t.chars().collect();
    c = sub_between(&c, &["点", "."], ascii_alnum, '.');
    c = sub_between(&c, &["下划线", "下斜杠", "下横线"], ascii_alnum, '_');
    c = sub_between(&c, &["杠", "横杠", "减号"], |x| ascii_alnum(x) || cn_digit(x).is_some(), '-');
    c = sub_between(&c, &["斜杠"], ascii_alnum, '/');
    c = digits_after_marker(&c);
    c = join_spaced_letters(&c);
    c.into_iter().collect()
}
