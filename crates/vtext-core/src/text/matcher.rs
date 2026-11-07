//! Hotword matcher: replace transcript windows that sound like a hotword.
//! Port of `HotwordMatcher` in asr-bench `correct/phoneme.py`.
//!
//! A window is replaced when score >= `replace_at` and the window is all ASCII (pure Chinese windows
//! collide too easily), otherwise listed as a candidate when score >= `suggest_at`.
//! `Hit::start`/`end` are char (code point) indices into the text, as in Python.

use super::normalize::{normalize, tokenize};
use super::phonetic::{join_split_vocab, phonetic_key, tokens};

const MIN_KEY: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub start: usize,
    pub end: usize,
    pub source: String,
    pub hotword: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchResult {
    pub text: String,
    pub replaced: Vec<Hit>,
    pub candidates: Vec<String>,
}

pub struct HotwordMatcher {
    replace_at: f64,
    suggest_at: f64,
    hotwords: Vec<String>,
    words: Vec<(String, Vec<char>)>,
    max_len: usize,
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn is_joinable_gap(g: &[char]) -> bool {
    g.iter().all(|c| c.is_whitespace() || matches!(c, '.' | '_' | '-'))
}

/// True when the scorer sees no difference (case, full-width).
fn scored_same(a: &str, b: &str) -> bool {
    tokenize(&normalize(a, &[])) == tokenize(&normalize(b, &[]))
}

impl HotwordMatcher {
    pub fn new(hotwords: &[String], replace_at: f64, suggest_at: f64) -> Self {
        let mut uniq: Vec<String> = Vec::new();
        for h in hotwords {
            if !uniq.contains(h) {
                uniq.push(h.clone());
            }
        }
        let words: Vec<(String, Vec<char>)> = uniq
            .iter()
            .filter_map(|w| {
                let k: Vec<char> = phonetic_key(w).chars().collect();
                (k.len() >= MIN_KEY).then(|| (w.clone(), k))
            })
            .collect();
        let max_len = words.iter().map(|(_, k)| k.len()).max().unwrap_or(0);
        Self { replace_at, suggest_at, hotwords: uniq, words, max_len }
    }

    fn hits(&self, text: &str) -> Vec<(Hit, bool)> {
        let chars: Vec<char> = text.chars().collect();
        let toks = tokens(&chars);
        let mut hits = Vec::new();
        for i in 0..toks.len() {
            let mut key: Vec<char> = Vec::new();
            let mut ascii_only = true;
            for j in i..toks.len() {
                if j > i && !is_joinable_gap(&chars[toks[j - 1].end..toks[j].start]) {
                    break;
                }
                key.extend(toks[j].key.chars());
                ascii_only &= toks[j].ascii;
                if key.len() as f64 > 1.5 * self.max_len as f64 {
                    break;
                }
                if key.len() < MIN_KEY {
                    continue;
                }
                let (start, end) = (toks[i].start, toks[j].end);
                for (word, wkey) in &self.words {
                    let (kl, wl) = (key.len() as f64, wkey.len() as f64);
                    if !(0.5 * wl <= kl && kl <= 1.5 * wl) {
                        continue;
                    }
                    let score = 1.0 - levenshtein(&key, wkey) as f64 / key.len().max(wkey.len()) as f64;
                    if score >= self.suggest_at {
                        let source: String = chars[start..end].iter().collect();
                        hits.push((Hit { start, end, source, hotword: word.clone(), score }, ascii_only));
                    }
                }
            }
        }
        hits
    }

    pub fn apply(&self, text: &str) -> MatchResult {
        // Exact (separator/case-insensitive) matches first.
        let text = join_split_vocab(text, &self.hotwords);
        let mut all = self.hits(&text);
        // Stable sort: score desc, then span length desc.
        all.sort_by(|a, b| {
            b.0.score
                .partial_cmp(&a.0.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then((b.0.end - b.0.start).cmp(&(a.0.end - a.0.start)))
        });
        let mut chosen: Vec<(Hit, bool)> = Vec::new();
        for (hit, ascii_only) in all {
            if chosen.iter().all(|(c, _)| hit.end <= c.start || hit.start >= c.end) {
                chosen.push((hit, ascii_only));
            }
        }
        let mut replaced: Vec<Hit> = chosen
            .iter()
            .filter(|(h, ascii_only)| h.score >= self.replace_at && *ascii_only && !scored_same(&h.source, &h.hotword))
            .map(|(h, _)| h.clone())
            .collect();
        replaced.sort_by_key(|h| h.start);
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut pos = 0;
        for h in &replaced {
            out.extend(&chars[pos..h.start]);
            out.push_str(&h.hotword);
            pos = h.end;
        }
        out.extend(&chars[pos..]);
        let mut candidates: Vec<String> = Vec::new();
        for (h, _) in &chosen {
            if !candidates.contains(&h.hotword) {
                candidates.push(h.hotword.clone());
            }
        }
        MatchResult { text: out, replaced, candidates }
    }
}
