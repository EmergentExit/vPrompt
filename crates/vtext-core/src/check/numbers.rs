//! Number extraction for the fidelity check: which numbers did the speaker say, which appear in the output.
use std::collections::HashSet;

const CN_DIGITS: &str = "零〇一二两三四五六七八九";
const CN_UNITS: &str = "十百千万";

fn cn_digit(c: char) -> Option<u128> {
    Some(match c {
        '零' | '〇' => 0,
        '一' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

fn cn_unit(c: char) -> u128 {
    match c {
        '十' => 10,
        '百' => 100,
        '千' => 1000,
        _ => 10000,
    }
}

fn cn_int(s: &str) -> u128 {
    let (mut total, mut section, mut digit) = (0u128, 0u128, 0u128);
    for ch in s.chars() {
        if let Some(d) = cn_digit(ch) {
            digit = d;
        } else if ch == '万' {
            total = total.saturating_add(section.saturating_add(digit).saturating_mul(10000));
            section = 0;
            digit = 0;
        } else {
            let mult = if digit == 0 { 1 } else { digit };
            section = section.saturating_add(mult * cn_unit(ch));
            digit = 0;
        }
    }
    total.saturating_add(section).saturating_add(digit)
}

/// Canonical form of a number: integers without leading zeros, decimals as floats ("8.0" stays decimal).
pub fn norm_num(s: &str) -> String {
    if s.contains('.') {
        match s.parse::<f64>() {
            Ok(f) => format!("{f:?}"),
            Err(_) => s.to_string(),
        }
    } else {
        let t = s.trim_start_matches('0');
        if t.is_empty() { "0".to_string() } else { t.to_string() }
    }
}

/// Every maximal `\d+(\.\d+)?` run.
fn digit_numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let s = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            out.push(chars[s..i].iter().collect());
        } else {
            i += 1;
        }
    }
    out
}

/// Every number the speaker said, as digits: "七点二" -> "7.2", "一百二十" -> "120", "8点几" -> "8".
pub fn numbers_said(text: &str) -> HashSet<String> {
    let mut out: HashSet<String> = digit_numbers(text).iter().map(|n| norm_num(n)).collect();
    let chars: Vec<char> = text.chars().collect();
    let is_cn = |c: char| CN_DIGITS.contains(c) || CN_UNITS.contains(c);
    let mut i = 0;
    while i < chars.len() {
        if !is_cn(chars[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < chars.len() && is_cn(chars[i]) {
            i += 1;
        }
        let whole: String = chars[s..i].iter().collect();
        let mut value = cn_int(&whole).to_string();
        if i + 1 < chars.len() && chars[i] == '点' && CN_DIGITS.contains(chars[i + 1]) {
            i += 1;
            value.push('.');
            while i < chars.len() && CN_DIGITS.contains(chars[i]) {
                value.push(char::from_digit(cn_digit(chars[i]).unwrap() as u32, 10).unwrap());
                i += 1;
            }
        }
        out.insert(norm_num(&value));
    }
    out
}

/// `numbers_said` plus two more readings of Chinese numerals, for the fidelity check only (the
/// Python-ported `find_additions` keeps the original rule):
/// - an approximation pair of adjacent digits counts both ways: "三四个" -> 3 and 4, "五六十" -> 50 and 60
///   (the second digit is the first plus one, as in 一两/三四/七八);
/// - a run of digits without units is also read position by position: "二零二六" -> 2026, "一零四" -> 104.
pub fn numbers_said_readings(text: &str) -> HashSet<String> {
    let mut out = numbers_said(text);
    let chars: Vec<char> = text.chars().collect();
    let is_cn = |c: char| CN_DIGITS.contains(c) || CN_UNITS.contains(c);
    let mut i = 0;
    while i < chars.len() {
        if !is_cn(chars[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < chars.len() && is_cn(chars[i]) {
            i += 1;
        }
        let run = &chars[s..i];
        // Positional ("二零二六" -> 2026) only for runs that read as a digit string: three or more
        // digits, or any run containing 零/〇. Two plain digits are an approximation pair ("三四" =
        // 3 or 4), and reading them as 34 would let a model hide an invented number.
        let has_zero = run.iter().any(|&c| c == '零' || c == '〇');
        if (run.len() >= 3 || has_zero) && run.iter().all(|&c| cn_digit(c).is_some()) {
            let digits: String = run.iter().map(|&c| char::from_digit(cn_digit(c).unwrap() as u32, 10).unwrap()).collect();
            out.insert(norm_num(&digits));
        }
        for k in 0..run.len().saturating_sub(1) {
            let (Some(a), Some(b)) = (cn_digit(run[k]), cn_digit(run[k + 1])) else { continue };
            if a == 0 || b != a + 1 {
                continue;
            }
            for drop in [k + 1, k] {
                let one: String = run.iter().enumerate().filter(|(j, _)| *j != drop).map(|(_, c)| *c).collect();
                out.insert(cn_int(&one).to_string());
            }
        }
    }
    out
}

/// Numbers standing alone in the text (not part of a word, path, version or identifier).
pub fn bare_numbers(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let blocked_before = i > 0 && (word(chars[i - 1]) || chars[i - 1] == '.' || chars[i - 1] == '-');
        if !chars[i].is_ascii_digit() || blocked_before {
            i += 1;
            continue;
        }
        let s = i;
        let mut e = i;
        while e < chars.len() && chars[e].is_ascii_digit() {
            e += 1;
        }
        let int_end = e;
        let mut f = e;
        if f + 1 < chars.len() && chars[f] == '.' && chars[f + 1].is_ascii_digit() {
            f += 1;
            while f < chars.len() && chars[f].is_ascii_digit() {
                f += 1;
            }
            if f >= chars.len() || !word(chars[f]) {
                out.push(chars[s..f].iter().collect());
                i = f;
                continue;
            }
        }
        if int_end >= chars.len() || !word(chars[int_end]) {
            out.push(chars[s..int_end].iter().collect());
            i = int_end;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Approximation pairs ("三四个", "七八个") are two numbers, never their concatenation.
    #[test]
    fn approximation_pairs_are_not_concatenated() {
        let r = numbers_said_readings("三四个文件");
        assert!(r.contains("3") && r.contains("4"), "{r:?}");
        assert!(!r.contains("34"), "invented 34 hidden: {r:?}");
        let r = numbers_said_readings("七八个");
        assert!(r.contains("7") && r.contains("8"), "{r:?}");
        assert!(!r.contains("78"), "invented 78 hidden: {r:?}");
        let r = numbers_said_readings("五六十行");
        assert!(r.contains("50") && r.contains("60"), "{r:?}");
        assert!(!r.contains("56") && !r.contains("510"), "{r:?}");
    }

    /// Positional reading stays for spelled-out digit strings: long runs, or any run with 零/〇.
    #[test]
    fn positional_reading_of_long_or_zero_runs() {
        assert!(numbers_said_readings("二零二六").contains("2026"));
        assert!(numbers_said_readings("一零四").contains("104"));
        assert!(numbers_said_readings("二零").contains("20"));
        // Two digits without 零 are an approximation pair, not a two-digit number.
        assert!(!numbers_said_readings("三四").contains("34"));
    }
}
