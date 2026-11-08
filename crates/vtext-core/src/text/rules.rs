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

/// Connectors that mean the two verb phrases are a sequence, not a restart.
const CONNECTORS: [char; 7] = ['再', '又', '才', '就', '然', '接', '随'];

/// Collapses an immediately repeated verb+aspect start:
/// `跑完改完跑一下测试` -> `改完跑一下测试`, `跑完，改完…` likewise.
/// Conservative: the fragments must be adjacent (only an optional comma/space
/// between), each 1–2 Han characters, with the same aspect particle. Sequences
/// (`先跑完，再改完`), non-adjacent repeats (`跑完测试再改完`), sentence objects
/// (`吃完晚饭改完代码`) and English are left alone.
pub fn collapse_false_starts(text: &str) -> (String, bool) {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        // The regex crate has no backreferences: capture both aspect particles
        // and compare them below.
        regex::Regex::new(r"(\p{Han}{1,2})(完|了|过)([，,、\s]?)(\p{Han}{1,2})(完|了|过)")
            .expect("false-start regex")
    });
    let mut changed = false;
    let out = re
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let original = caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string();
            if caps.get(2).map(|m| m.as_str()) != caps.get(5).map(|m| m.as_str()) {
                return original; // different aspect particle: not a restart
            }
            let second = caps.get(4).map(|m| m.as_str()).unwrap_or("");
            if second.chars().next().is_some_and(|c| CONNECTORS.contains(&c)) {
                return original;
            }
            changed = true;
            format!("{second}{}", &caps[2])
        })
        .into_owned();
    (out, changed)
}

#[cfg(test)]
mod false_start_tests {
    use super::collapse_false_starts;

    #[test]
    fn collapses_an_adjacent_repeated_start() {
        assert_eq!(
            collapse_false_starts("帮我看一下脚本，跑完改完跑一下测试，有挂的告诉我"),
            ("帮我看一下脚本，改完跑一下测试，有挂的告诉我".to_string(), true)
        );
        assert_eq!(
            collapse_false_starts("跑完，改完跑一下测试"),
            ("改完跑一下测试".to_string(), true)
        );
    }

    #[test]
    fn leaves_sequences_non_adjacent_repeats_and_objects_alone() {
        for text in [
            "先跑完，再改完",
            "跑完测试再改完",
            "吃完晚饭改完代码",
            "I mean, let's— let's just fix it",
        ] {
            assert_eq!(collapse_false_starts(text), (text.to_string(), false), "{text}");
        }
    }
}
