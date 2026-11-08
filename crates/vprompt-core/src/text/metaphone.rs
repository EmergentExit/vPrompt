//! Port of jellyfish's `metaphone` (pure-Python `_jellyfish.py`), rule for rule.

use unicode_normalization::UnicodeNormalization;

/// Metaphone key of `input`, upper-case. Non-ASCII letters are NFKD-decomposed first.
pub fn metaphone(input: &str) -> String {
    let lowered = input.to_lowercase();
    let mut s: Vec<char> = lowered.nfkd().collect();
    let starts = |s: &[char], p: &str| {
        let p: Vec<char> = p.chars().collect();
        s.len() >= 2 && s[..2] == p[..]
    };
    if ["kn", "gn", "pn", "wr", "ae"].iter().any(|p| starts(&s, p)) {
        s.remove(0);
    }
    // '*' stands for "past the end" (Python uses the sentinel "*****").
    let at = |i: usize| s.get(i).copied().unwrap_or('*');
    let vowel = |c: char| "aeiou".contains(c);
    let iey = |c: char| "iey".contains(c);
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i];
        let next = at(i + 1);
        let nn = at(i + 2);
        if c == next && c != 'c' {
            i += 1;
            continue;
        }
        match c {
            'a' | 'e' | 'i' | 'o' | 'u' => {
                if i == 0 || s[i - 1] == ' ' {
                    out.push(c);
                }
            }
            'b' => {
                // Rust jellyfish (what asr-bench runs) drops a final b after m ("dumb").
                if !(i > 0 && s[i - 1] == 'm' && i + 1 == s.len()) {
                    out.push('b');
                }
            }
            'c' => {
                if (next == 'i' && nn == 'a') || next == 'h' {
                    out.push('x');
                    i += 1;
                } else if iey(next) {
                    out.push('s');
                    i += 1;
                } else {
                    out.push('k');
                }
            }
            'd' => {
                if next == 'g' && iey(nn) {
                    out.push('j');
                    i += 2;
                } else {
                    out.push('t');
                }
            }
            'f' | 'j' | 'l' | 'm' | 'n' | 'r' => out.push(c),
            'g' => {
                if iey(next) {
                    out.push('j');
                } else if next == 'h' && !vowel(nn) {
                    i += 1;
                } else if next == 'n' && i + 2 == s.len() {
                    i += 1;
                } else {
                    out.push('k');
                }
            }
            'h' => {
                if i == 0 || vowel(next) || !vowel(s[i - 1]) {
                    out.push('h');
                }
            }
            'k' => {
                if i == 0 || s[i - 1] != 'c' {
                    out.push('k');
                }
            }
            'p' => {
                if next == 'h' {
                    out.push('f');
                    i += 1;
                } else {
                    out.push('p');
                }
            }
            'q' => out.push('k'),
            's' => {
                if next == 'h' {
                    out.push('x');
                    i += 1;
                } else if next == 'i' && (nn == 'o' || nn == 'a') {
                    out.push('x');
                    i += 2;
                } else {
                    out.push('s');
                }
            }
            't' => {
                if next == 'i' && (nn == 'o' || nn == 'a') {
                    out.push('x');
                } else if next == 'h' {
                    out.push('0');
                    i += 1;
                } else if next != 'c' || nn != 'h' {
                    out.push('t');
                }
            }
            'v' => out.push('f'),
            'w' => {
                if i == 0 && next == 'h' {
                    i += 1;
                    out.push('w');
                } else if vowel(next) {
                    out.push('w');
                }
            }
            'x' => {
                if i == 0 {
                    if next == 'h' || (next == 'i' && (nn == 'o' || nn == 'a')) {
                        out.push('x');
                    } else {
                        out.push('s');
                    }
                } else {
                    out.push_str("ks");
                }
            }
            'y' => {
                if vowel(next) {
                    out.push('y');
                }
            }
            'z' => out.push('s'),
            ' ' => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.to_uppercase()
}
