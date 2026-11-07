//! Traditional -> Simplified Chinese conversion, matching OpenCC `t2s` as implemented by
//! opencc-python-reimplemented (the converter used by asr-bench): split at sentence
//! separators, then longest-match with phrases first and single characters second.
//! Dictionaries (OpenCC, Apache-2.0) live in `data/`.

use std::collections::HashMap;
use std::sync::OnceLock;

struct Dict {
    map: HashMap<Vec<char>, Vec<char>>,
    max_len: usize,
    min_len: usize,
}

impl Dict {
    fn parse(src: &str) -> Dict {
        let mut map = HashMap::new();
        let (mut max_len, mut min_len) = (1, 1000);
        for line in src.lines() {
            let line = line.trim();
            let Some((k, v)) = line.split_once('\t') else { continue };
            let k: Vec<char> = k.chars().collect();
            let v: Vec<char> = v.split(' ').next().unwrap_or("").chars().collect();
            max_len = max_len.max(k.len());
            min_len = min_len.min(k.len());
            map.insert(k, v);
        }
        Dict { map, max_len, min_len }
    }

    /// Longest, then leftmost match: (start, len, value).
    fn find(&self, s: &[char]) -> Option<(usize, usize, &[char])> {
        let mut len = s.len().min(self.max_len);
        while len >= self.min_len && len > 0 {
            for i in 0..=(s.len() - len) {
                if let Some(v) = self.map.get(&s[i..i + len]) {
                    return Some((i, len, v));
                }
            }
            len -= 1;
        }
        None
    }
}

fn dicts() -> &'static [Dict; 2] {
    static D: OnceLock<[Dict; 2]> = OnceLock::new();
    D.get_or_init(|| {
        [
            Dict::parse(include_str!("data/TSPhrases.txt")),
            Dict::parse(include_str!("data/TSCharacters.txt")),
        ]
    })
}

fn convert_with(s: &[char], k: usize, out: &mut String) {
    let ds = dicts();
    let mut s = s;
    while !s.is_empty() {
        if k >= ds.len() {
            out.extend(s);
            return;
        }
        match ds[k].find(s) {
            None => return convert_with(s, k + 1, out),
            Some((i, len, v)) => {
                convert_with(&s[..i], k, out);
                out.extend(v);
                s = &s[i + len..];
            }
        }
    }
}

/// Characters OpenCC's segmenter cuts at (`\s+` plus punctuation).
fn is_separator(c: char) -> bool {
    super::normalize::is_py_space(c)
        || "-,.?!*　，。、；：？！…“”‘’『』「」﹁﹂—－（）《》〈〉～．／＼︒︑︔︓︿﹀︹︺︙︐［﹇］﹈︕︖︰︳︴︽︾︵︶｛︷｝︸﹃﹄【︻】︼".contains(c)
}

pub fn t2s(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut seg: Vec<char> = Vec::new();
    for c in text.chars() {
        if is_separator(c) {
            convert_with(&seg, 0, &mut out);
            seg.clear();
            out.push(c);
        } else {
            seg.push(c);
        }
    }
    convert_with(&seg, 0, &mut out);
    out
}
