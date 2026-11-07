//! Turn raw LLM output into checked results (port of asr-bench correct/output.py struct part).
use std::collections::HashSet;

use serde_json::Value;

use super::numbers::{bare_numbers, norm_num, numbers_said};
use crate::context_text::PromptContext;
use crate::text::normalize::{normalize, tokenize};

/// Output/input token ratio outside this range means the model answered or dropped text.
pub const RATIO_RANGE: (f64, f64) = (0.4, 1.8);
/// Inputs shorter than this (non-whitespace chars) are pasted as the clean text.
pub const SHORT_INPUT_CHARS: usize = 20;

const QUOTES: [(char, char); 4] = [('"', '"'), ('\'', '\''), ('\u{201c}', '\u{201d}'), ('\u{300c}', '\u{300d}')];

fn strip_think(raw: &str) -> String {
    let mut out = raw.to_string();
    while let Some(s) = out.find("<think>") {
        match out[s + 7..].find("</think>") {
            Some(e) => out.replace_range(s..s + 7 + e + 8, ""),
            None => break,
        }
    }
    // Unclosed thinking (ran out of tokens): nothing after it is usable.
    if let Some(s) = out.find("<think>") {
        out.truncate(s);
    }
    out
}

fn unfence(s: &str) -> Option<String> {
    if s.len() < 6 || !s.starts_with("```") || !s.ends_with("```") {
        return None;
    }
    let inner = &s[3..s.len() - 3];
    let tag_end = inner.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).unwrap_or(inner.len());
    let rest = &inner[tag_end..];
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    let rest = rest.strip_suffix('\n').unwrap_or(rest);
    Some(rest.to_string())
}

pub fn clean_output(raw: &str) -> String {
    let mut out = strip_think(raw).trim().to_string();
    if let Some(inner) = unfence(&out) {
        out = inner.trim().to_string();
    }
    out = out.replace("<transcript>", "").replace("</transcript>", "").trim().to_string();
    for (left, right) in QUOTES {
        let n = out.chars().count();
        if n > 1 && out.starts_with(left) && out.ends_with(right) {
            let inner: String = out.chars().skip(1).take(n - 2).collect();
            out = inner.trim().to_string();
        }
    }
    out
}

fn count(s: &str) -> usize {
    tokenize(&normalize(s, &[])).len()
}

pub fn ratio_ok(src: &str, out: &str) -> bool {
    let n = count(src);
    if n == 0 {
        return true;
    }
    let r = count(out) as f64 / n as f64;
    RATIO_RANGE.0 <= r && r <= RATIO_RANGE.1
}

// ---- structured-prompt mode ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefSource {
    Agent,
    Terminal,
    Git,
}

/// A line the model claims to quote from the context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    pub source: RefSource,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructParts {
    pub clean: String,
    pub structured: String,
    pub template: String,
    pub refs: Vec<Ref>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

fn parse_refs(data: &Value) -> Vec<Ref> {
    let Some(items) = data.get("refs").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let source = match item.get("source")?.as_str()? {
                "agent" => RefSource::Agent,
                "terminal" => RefSource::Terminal,
                "git" => RefSource::Git,
                _ => return None,
            };
            let text = item.get("text")?.as_str()?.trim();
            (!text.is_empty()).then(|| Ref { source, text: text.to_string() })
        })
        .collect()
}

/// Raw JSON {clean, structured, template, refs?} -> parts (Err if malformed).
pub fn parse_struct(raw: &str) -> Result<StructParts, ParseError> {
    // Plain JSON first: `clean_output` strips `<think>` spans, which would mangle a ref that quotes the
    // literal text "<think>" from the agent's reply.
    let data: Value = match serde_json::from_str(raw.trim()) {
        Ok(v) => v,
        Err(_) => serde_json::from_str(&clean_output(raw))
            .map_err(|e| ParseError(format!("bad struct JSON: {e}")))?,
    };
    let field = |k: &str| data.as_object().and_then(|o| o.get(k)).and_then(Value::as_str);
    let (Some(clean), Some(structured)) = (field("clean"), field("structured")) else {
        return Err(ParseError("bad struct JSON: clean/structured missing".into()));
    };
    Ok(StructParts {
        clean: clean.trim().to_string(),
        structured: structured.trim().to_string(),
        template: field("template").unwrap_or("").trim().to_string(),
        refs: parse_refs(&data),
    })
}

/// Code-ish ASCII words, paths split into their parts: "@src/a.ts" -> ["src", "a.ts"].
fn idents(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split(['/', '\\']) {
        let chars: Vec<char> = part.chars().collect();
        let body = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-';
        let mut i = 0;
        while i < chars.len() {
            if !chars[i].is_ascii_alphabetic() {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < chars.len() && body(chars[j]) {
                j += 1;
            }
            // Longest run ending in an alphanumeric, else the lone first letter.
            let mut end = i + 1;
            for k in (i + 2..=j).rev() {
                if chars[k - 1].is_ascii_alphanumeric() {
                    end = k;
                    break;
                }
            }
            out.push(chars[i..end].iter().collect());
            i = end;
        }
    }
    out
}

/// Identifiers in the structured prompt that the speaker never said and `known` doesn't have:
/// the cheap, automatic half of the fidelity check (made-up paths, functions, flags, numbers).
pub fn find_additions(clean: &str, structured: &str, known: &[String]) -> Vec<String> {
    let mut have: HashSet<String> = idents(clean).iter().map(|w| w.to_lowercase()).collect();
    for v in known {
        have.extend(idents(v).iter().map(|w| w.to_lowercase()));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for w in idents(structured) {
        let lw = w.to_lowercase();
        if !have.contains(&lw) && seen.insert(lw) {
            out.push(w);
        }
    }
    let mut said = numbers_said(clean);
    for v in known {
        said.extend(numbers_said(v));
    }
    for n in bare_numbers(structured) {
        // Made-up numbers: "八点几" written as "8.0".
        if !said.contains(&norm_num(&n)) && !seen.contains(&n) {
            seen.insert(n.clone());
            out.push(n);
        }
    }
    out
}

/// Identifiers the speaker said that the structured prompt lost.
pub fn find_drops(clean: &str, structured: &str) -> Vec<String> {
    let have = structured.to_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for w in idents(clean) {
        let lw = w.to_lowercase();
        if !have.contains(&lw) && seen.insert(lw) {
            out.push(w);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    BadJson,
    Empty,
    Ratio,
    /// The structured version added or lost identifiers (see `enforce_fidelity`).
    Fidelity,
}

impl Fallback {
    pub fn as_str(self) -> &'static str {
        match self {
            Fallback::BadJson => "bad_json",
            Fallback::Empty => "empty",
            Fallback::Ratio => "ratio",
            Fallback::Fidelity => "fidelity",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructOut {
    pub clean: String,
    pub structured: String,
    pub template: String,
    pub refs: Vec<Ref>,
    pub fallback: Option<Fallback>,
    pub additions: Vec<String>,
    pub drops: Vec<String>,
}

fn fallback_out(text: &str, why: Fallback) -> StructOut {
    StructOut {
        clean: text.to_string(),
        structured: text.to_string(),
        template: "none".to_string(),
        refs: Vec::new(),
        fallback: Some(why),
        additions: Vec::new(),
        drops: Vec::new(),
    }
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Keep only refs whose text is a (whitespace-collapsed) substring of the context they claim to quote.
fn filter_refs(refs: Vec<Ref>, context: &PromptContext) -> Vec<Ref> {
    let agent = collapse(&context.agent_recent);
    let terminal = collapse(&context.terminal_tail);
    let git = collapse(&context.git_summary);
    refs.into_iter()
        .filter(|r| {
            let text = collapse(&r.text);
            let source = match r.source {
                RefSource::Agent => &agent,
                RefSource::Terminal => &terminal,
                RefSource::Git => &git,
            };
            !text.is_empty() && source.contains(&text)
        })
        .collect()
}

/// Raw {clean, structured, template, refs} JSON -> checked result. A rejected clean also rejects the
/// structured part (it was built from it); both fall back to the input transcript.
pub fn postprocess_struct(text: &str, raw: &str, known: &[String], context: &PromptContext) -> StructOut {
    let Ok(parts) = parse_struct(raw) else {
        return fallback_out(text, Fallback::BadJson);
    };
    let StructParts { clean, mut structured, template, refs } = parts;
    if clean.is_empty() {
        return fallback_out(text, Fallback::Empty);
    }
    if !ratio_ok(text, &clean) {
        return fallback_out(text, Fallback::Ratio);
    }
    let mut template = template;
    let mut refs = refs;
    let short = clean.chars().filter(|c| !c.is_whitespace()).count() < SHORT_INPUT_CHARS;
    if short || structured.is_empty() {
        // Short inputs are pasted as the clean text.
        structured = clean.clone();
        template = "none".to_string();
        refs.clear();
    }
    let refs = filter_refs(refs, context);
    let additions = find_additions(&clean, &structured, known);
    let drops = find_drops(&clean, &structured);
    if template.is_empty() {
        template = "other".to_string();
    }
    StructOut { clean, structured, template, refs, fallback: None, additions, drops }
}

/// The spec's fidelity rule on top of `postprocess_struct` (which, like the Python
/// original, only reports): a structured version that added identifiers the speaker
/// never said, or lost ones they did say, is replaced by the clean version.
/// `additions` / `drops` are kept so the UI can say why.
pub fn enforce_fidelity(mut out: StructOut) -> StructOut {
    if out.fallback.is_none() && (!out.additions.is_empty() || !out.drops.is_empty()) {
        out.structured = out.clean.clone();
        out.template = "none".to_string();
        out.refs.clear();
        out.fallback = Some(Fallback::Fidelity);
    }
    out
}

// ---- streaming ----

fn hex4(chars: &[char], i: usize) -> Option<u32> {
    let s: String = chars.get(i..i + 4)?.iter().collect();
    u32::from_str_radix(&s, 16).ok()
}

/// Read a JSON string body starting after the opening quote. Returns (decoded, closed).
/// A trailing incomplete escape is dropped.
fn read_string(chars: &[char], i: &mut usize) -> (String, bool) {
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        *i += 1;
        match c {
            '"' => return (out, true),
            '\\' => {
                let Some(&e) = chars.get(*i) else { return (out, false) };
                *i += 1;
                match e {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'u' => {
                        let Some(hi) = hex4(chars, *i) else { return (out, false) };
                        *i += 4;
                        if (0xD800..0xDC00).contains(&hi) {
                            // Need a following \uXXXX low surrogate; wait for it if not yet arrived.
                            if *i >= chars.len() || (chars[*i] == '\\' && *i + 1 >= chars.len()) {
                                return (out, false);
                            }
                            if chars[*i] == '\\' && chars[*i + 1] == 'u' {
                                match hex4(chars, *i + 2) {
                                    Some(lo) if (0xDC00..0xE000).contains(&lo) => {
                                        *i += 6;
                                        let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                        out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                                    }
                                    Some(_) => out.push('\u{fffd}'),
                                    None => return (out, false),
                                }
                            } else {
                                out.push('\u{fffd}');
                            }
                        } else {
                            out.push(char::from_u32(hi).unwrap_or('\u{fffd}'));
                        }
                    }
                    other => out.push(other), // \" \\ \/ and unknown escapes
                }
            }
            c => out.push(c),
        }
    }
    (out, false)
}

/// Value of the top-level string field `key` in a JSON object that is still being generated.
/// Returns the decoded text so far and whether the closing quote has arrived.
pub fn partial_field(raw_so_far: &str, key: &str) -> Option<(String, bool)> {
    let raw = raw_so_far.rsplit("</think>").next().unwrap_or(raw_so_far);
    let chars: Vec<char> = raw.chars().collect();
    let (mut i, mut depth, mut expect_key) = (0usize, 0usize, false);
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '{' => {
                depth += 1;
                expect_key = depth == 1;
            }
            '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 1 => expect_key = true,
            '"' => {
                let is_key = depth == 1 && expect_key;
                let (s, closed) = read_string(&chars, &mut i);
                if !is_key {
                    continue;
                }
                expect_key = false;
                if !closed {
                    return None;
                }
                if s != key {
                    continue;
                }
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                if chars.get(i) != Some(&':') {
                    return None;
                }
                i += 1;
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                if chars.get(i) != Some(&'"') {
                    return None;
                }
                i += 1;
                return Some(read_string(&chars, &mut i));
            }
            _ => {}
        }
    }
    None
}
