//! Phonetic keys and deterministic join/split of multi-part names.
//! Port of the key helpers in asr-bench `correct/phoneme.py`.

use pinyin::ToPinyin;

use super::metaphone::metaphone;

/// Characters whose reading differs from `pypinyin.lazy_pinyin` (first reading, no tone).
/// Empty so far: every golden case agrees with the `pinyin` crate.
const PINYIN_OVERRIDES: &[(char, &str)] = &[];

fn is_cjk(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

fn is_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// One token of the transcript: an ASCII alphanumeric run or a single CJK character.
#[derive(Debug, Clone)]
pub(crate) struct Token {
    /// Char index of the first char.
    pub start: usize,
    /// Char index one past the last char.
    pub end: usize,
    pub key: String,
    pub ascii: bool,
}

/// Python `_TOKEN.finditer`, with char-index spans.
pub(crate) fn tokens(chars: &[char]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_alnum(c) {
            let mut j = i;
            while j < chars.len() && is_alnum(chars[j]) {
                j += 1;
            }
            let text: String = chars[i..j].iter().collect();
            out.push(Token { start: i, end: j, key: token_key(&text), ascii: true });
            i = j;
        } else if is_cjk(c) {
            out.push(Token { start: i, end: i + 1, key: token_key(&c.to_string()), ascii: false });
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Python `_PART.findall`: `[A-Z]+(?![a-z])|[A-Z]?[a-z]+|[0-9]+`.
fn parts(s: &str) -> Vec<String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i].is_ascii_uppercase() {
            let mut j = i;
            while j < c.len() && c[j].is_ascii_uppercase() {
                j += 1;
            }
            let followed_lower = j < c.len() && c[j].is_ascii_lowercase();
            if !followed_lower {
                out.push(c[i..j].iter().collect());
                i = j;
            } else if j - i >= 2 {
                // Backtrack one capital so the lookahead sees a capital, not a lowercase.
                out.push(c[i..j - 1].iter().collect());
                i = j - 1;
            } else {
                let mut k = j;
                while k < c.len() && c[k].is_ascii_lowercase() {
                    k += 1;
                }
                out.push(c[i..k].iter().collect());
                i = k;
            }
        } else if c[i].is_ascii_lowercase() {
            let mut k = i;
            while k < c.len() && c[k].is_ascii_lowercase() {
                k += 1;
            }
            out.push(c[i..k].iter().collect());
            i = k;
        } else if c[i].is_ascii_digit() {
            let mut k = i;
            while k < c.len() && c[k].is_ascii_digit() {
                k += 1;
            }
            out.push(c[i..k].iter().collect());
            i = k;
        } else {
            i += 1;
        }
    }
    out
}

fn pinyin_of(c: char) -> String {
    if let Some((_, p)) = PINYIN_OVERRIDES.iter().find(|(k, _)| *k == c) {
        return (*p).to_string();
    }
    match c.to_pinyin() {
        // pypinyin spells u-umlaut as "v" (lv, nve); the pinyin crate writes it as u-umlaut.
        Some(p) => p.plain().replace('\u{fc}', "v"),
        None => c.to_string(),
    }
}

/// Python `_token_key` for one token (ASCII run or a single CJK character).
pub(crate) fn token_key(token: &str) -> String {
    if !token.is_ascii() {
        let c = token.chars().next().unwrap();
        return metaphone(&pinyin_of(c));
    }
    parts(token)
        .iter()
        .map(|p| if p.chars().all(|c| c.is_ascii_digit()) { p.clone() } else { metaphone(&p.to_lowercase()) })
        .collect()
}

/// Sound-alike key of `text`: Chinese via pinyin, English split on camelCase/digits, all through metaphone.
pub fn phonetic_key(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    tokens(&chars).into_iter().map(|t| t.key).collect()
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !(*c == '-' || *c == '_' || c.is_whitespace())).collect::<String>().to_lowercase()
}

/// Words (`[A-Za-z0-9]+`) as char spans.
fn words(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if is_alnum(chars[i]) {
            let mut j = i;
            while j < chars.len() && is_alnum(chars[j]) {
                j += 1;
            }
            out.push((i, j));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// Full match of `\s*(?:(?:[-_/]|杠|横杠|下划线)\s*)*`. `/` is not in the Python original: local ASR
/// writes spoken snake names as `extract/project/vocab`.
fn is_gap(g: &[char]) -> bool {
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < g.len() && g[*i].is_whitespace() {
            *i += 1;
        }
    };
    skip_ws(&mut i);
    while i < g.len() {
        let rest = &g[i..];
        let starts = |p: &str| {
            let p: Vec<char> = p.chars().collect();
            rest.len() >= p.len() && rest[..p.len()] == p[..]
        };
        if rest[0] == '-' || rest[0] == '_' || rest[0] == '/' || starts("杠") {
            i += 1;
        } else if starts("横杠") {
            i += 2;
        } else if starts("下划线") {
            i += 3;
        } else {
            return false;
        }
        skip_ws(&mut i);
    }
    true
}

/// "extract-杠symbols" / "use effect" / "Cache Key" -> the vocab spelling, when 2-4 adjacent English
/// words joined only by spaces, `-`, `_`, `/`, 杠 or 下划线 spell exactly a multi-part vocab name
/// (ignoring case and separators). Deterministic, so it runs before the fuzzy matcher.
pub fn join_split_vocab(text: &str, vocab: &[String]) -> String {
    let mut targets: Vec<(String, &String)> = Vec::new();
    for v in vocab {
        let vc: Vec<char> = v.chars().collect();
        let multi = words(&vc).len() >= 2 || vc.windows(2).any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
        if multi {
            let k = squash(v);
            if !targets.iter().any(|(t, _)| *t == k) {
                targets.push((k, v));
            }
        }
    }
    if targets.is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let ws = words(&chars);
    let mut out = String::new();
    let (mut pos, mut i) = (0usize, 0usize);
    while i < ws.len() {
        let mut hit: Option<(usize, &String)> = None;
        for n in [4usize, 3, 2] {
            let j = i + n;
            if j > ws.len() {
                continue;
            }
            if !(i..j - 1).all(|k| is_gap(&chars[ws[k].1..ws[k + 1].0])) {
                continue;
            }
            let key: String = ws[i..j].iter().flat_map(|&(a, b)| chars[a..b].iter()).collect::<String>().to_lowercase();
            if let Some((_, v)) = targets.iter().find(|(t, _)| *t == key) {
                hit = Some((j, v));
                break;
            }
        }
        if let Some((j, spelled)) = hit {
            out.extend(&chars[pos..ws[i].0]);
            out.push_str(spelled);
            pos = ws[j - 1].1;
            i = j;
        } else {
            i += 1;
        }
    }
    out.extend(&chars[pos..]);
    out
}

/// "a轮次" / "A 轮次" / "A-轮次" -> "A_轮次" for vocab names made of an ASCII prefix, `_` and Chinese
/// (column names such as `A_轮次`). The sound-alike matcher never rewrites windows with Chinese in them,
/// and ASR drops the underscore. The prefix must not continue an ASCII word ("data轮次" stays).
pub fn join_mixed_vocab(text: &str, vocab: &[String]) -> String {
    let shape = regex::Regex::new(r"^([A-Za-z0-9]+)_(\p{Han}+)$").expect("valid regex");
    let mut out = text.to_string();
    for v in vocab {
        let Some(c) = shape.captures(v) else { continue };
        let pat = format!(r"(?i){}\s*[-_]?\s*{}", regex::escape(&c[1]), regex::escape(&c[2]));
        let re = regex::Regex::new(&pat).expect("valid regex");
        let mut next = String::new();
        let mut pos = 0;
        for m in re.find_iter(&out) {
            let joined = out[..m.start()].chars().next_back().is_some_and(|p| p.is_ascii_alphanumeric() || p == '_');
            if joined {
                continue;
            }
            next.push_str(&out[pos..m.start()]);
            next.push_str(v);
            pos = m.end();
        }
        next.push_str(&out[pos..]);
        out = next;
    }
    out
}
