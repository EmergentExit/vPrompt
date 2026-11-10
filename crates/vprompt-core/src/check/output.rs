//! Turn raw LLM output into checked results (port of asr-bench correct/output.py struct part).
use std::collections::HashSet;

use regex::Regex;
use serde_json::Value;

use super::numbers::{bare_numbers, norm_num, numbers_said, numbers_said_readings};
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
}

impl Fallback {
    pub fn as_str(self) -> &'static str {
        match self {
            Fallback::BadJson => "bad_json",
            Fallback::Empty => "empty",
            Fallback::Ratio => "ratio",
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
    /// The structured version has code-like names the speaker never said, or lost ones they did say
    /// (`additions` / `drops` list them). The structured text is kept; the UI warns and offers clean.
    pub suspect: bool,
    /// The deterministic false-start rewrite changed the clean text.
    pub false_start: bool,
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
        suspect: false,
        false_start: false,
    }
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Keep only refs that (a) quote their own source verbatim, (b) are not just the
/// speaker's own words echoed back, and (c) are not repeats of another ref.
/// Without a deictic cue in the transcript, refs are not requested at all, so
/// anything the model returned is noise.
fn filter_refs(refs: Vec<Ref>, context: &PromptContext, transcript: &str, clean: &str) -> Vec<Ref> {
    if !crate::refs::has_deictic_cue(transcript) {
        return Vec::new();
    }
    let agent = collapse(&context.agent_recent);
    let terminal = collapse(&context.terminal_tail);
    let git = collapse(&context.git_summary);
    let said_transcript = crate::refs::compare_form(transcript);
    let said_clean = crate::refs::compare_form(clean);
    let mut seen = HashSet::new();
    refs.into_iter()
        .filter(|r| {
            let text = collapse(&r.text);
            let source = match r.source {
                RefSource::Agent => &agent,
                RefSource::Terminal => &terminal,
                RefSource::Git => &git,
            };
            if text.is_empty() || !source.contains(&text) {
                return false;
            }
            let cmp = crate::refs::compare_form(&text);
            if cmp.is_empty() {
                return false;
            }
            // Pure noise: the utterance itself, or a repeat of an earlier ref.
            if crate::refs::echoes(&cmp, &said_transcript) || crate::refs::echoes(&cmp, &said_clean) {
                return false;
            }
            seen.insert(cmp)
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
    // Deterministic guarantee on top of the prompt rule: small local models may
    // ignore instructions about repeated starts.
    let (clean, false_start) = crate::text::rules::collapse_false_starts(&clean);
    let mut template = template;
    let mut refs = refs;
    let short = clean.chars().filter(|c| !c.is_whitespace()).count() < SHORT_INPUT_CHARS;
    if short || structured.is_empty() {
        // Short inputs are pasted as the clean text (clean-only structured
        // rule). Refs are still kept when the speaker referred to something:
        // "还是那个报错" is exactly the short, reference-heavy case.
        structured = clean.clone();
        template = "none".to_string();
        if !crate::refs::has_deictic_cue(text) {
            refs.clear();
        }
    }
    let refs = filter_refs(refs, context, text, &clean);
    let additions = find_additions(&clean, &structured, known);
    let drops = find_drops(&clean, &structured);
    if template.is_empty() {
        template = "other".to_string();
    }
    StructOut {
        clean,
        structured,
        template,
        refs,
        fallback: None,
        additions,
        drops,
        suspect: false,
        false_start,
    }
}

/// One run of name characters (`A-Za-z0-9_.-/\`) in free text.
struct NameTok {
    /// The token without trailing `.`/`-` punctuation and without a trailing `()`.
    text: String,
    call: bool,
}

fn name_tokens(text: &str) -> Vec<NameTok> {
    let chars: Vec<char> = text.chars().collect();
    let body = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '/' | '\\');
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !body(chars[i]) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < chars.len() && body(chars[j]) {
            j += 1;
        }
        let call = chars.get(j) == Some(&'(') && chars.get(j + 1) == Some(&')');
        let mut tok: String = chars[i..j].iter().collect();
        while tok.ends_with(['.', '-']) {
            tok.pop();
        }
        if !tok.is_empty() {
            out.push(NameTok { text: tok, call });
        }
        i = j + if call { 2 } else { 0 };
    }
    out
}

fn is_numeric(tok: &str) -> bool {
    tok.chars().all(|c| c.is_ascii_digit() || c == '.') && tok.chars().any(|c| c.is_ascii_digit())
}

/// Camel/Pascal humps in an alphanumeric word: "getUser" 2, "LoginForm" 2, "HTTPServer" 2, "Task" 1.
fn humps(word: &str) -> usize {
    let cs: Vec<char> = word.chars().collect();
    let mut n = usize::from(!cs.is_empty());
    for k in 1..cs.len() {
        let boundary = cs[k].is_ascii_uppercase()
            && (cs[k - 1].is_ascii_lowercase()
                || cs[k - 1].is_ascii_digit()
                || (cs[k - 1].is_ascii_uppercase() && cs.get(k + 1).is_some_and(|c| c.is_ascii_lowercase())));
        if boundary {
            n += 1;
        }
    }
    n
}

/// The fidelity check only looks at code-like tokens; ordinary English words, headings and
/// rephrasing are never additions or drops. A token (a run of `A-Za-z0-9_.-/\`) is code-like when it
/// is not a plain number and any of these holds:
/// - it has a `.` between word characters (`LoginForm.vue`, `a.b`; but not `e.g.` / `i.e.`);
/// - it has an `_`;
/// - it has a `/` or `\` (a path), unless it is a short prose pair such as `and/or` or `I/O`
///   (every segment at most 3 characters);
/// - it is camelCase or PascalCase with at least 2 humps (`getUser`, `LoginForm`);
/// - it is followed by `()` (a call);
/// - it starts with `-` or `--` and a letter (a CLI flag).
///
/// Numbers are checked separately, with the existing numbers rule.
fn code_like(t: &NameTok) -> bool {
    let s = t.text.as_str();
    if is_numeric(s) {
        return false;
    }
    if t.call || s.contains('_') {
        return true;
    }
    let lower = s.to_lowercase();
    if lower == "e.g" || lower == "i.e" {
        return false;
    }
    if s.starts_with('-') {
        let rest = s.trim_start_matches('-');
        return s.len() - rest.len() <= 2 && rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    }
    let cs: Vec<char> = s.chars().collect();
    let dotted = (1..cs.len().saturating_sub(1))
        .any(|k| cs[k] == '.' && cs[k - 1].is_ascii_alphanumeric() && cs[k + 1].is_ascii_alphanumeric());
    if dotted {
        return true;
    }
    if s.contains(['/', '\\']) {
        return s.split(['/', '\\']).any(|seg| seg.chars().count() > 3);
    }
    s.chars().all(|c| c.is_ascii_alphanumeric()) && humps(s) >= 2
}

fn is_path(s: &str) -> bool {
    s.contains(['/', '\\'])
}

/// Last path component, lowercased.
fn final_part(s: &str) -> String {
    s.rsplit(['/', '\\']).next().unwrap_or(s).to_lowercase()
}

/// File name without its last extension ("loginform.vue" -> "loginform").
fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(k) if k > 0 => &name[..k],
        _ => name,
    }
}

/// Lowercased spellings under which a name can match: itself, its file name, and that name's stem.
fn variants(s: &str) -> Vec<String> {
    let full = s.to_lowercase();
    let fin = final_part(s);
    let st = stem(&fin).to_string();
    let mut v = vec![full];
    for x in [fin, st] {
        if !x.is_empty() && !v.contains(&x) {
            v.push(x);
        }
    }
    v
}

fn said_set(texts: &[&str]) -> HashSet<String> {
    texts.iter().flat_map(|t| name_tokens(t)).flat_map(|t| variants(&t.text)).collect()
}

fn known_set(known: &[String]) -> HashSet<String> {
    known.iter().flat_map(|k| name_tokens(k)).flat_map(|t| variants(&t.text)).collect()
}

/// Code-like names (and numbers) in the structured body that the speaker did not say.
/// A bare name passes when it was said in full (or is the file name of a said path); a path passes when
/// it, its file name or the file name's stem was said (in the clean text or the transcript), or when its
/// file name or stem is a known context name (path completion). List markers at line start are skipped.
/// A context-only plain name is an addition: context names are only legitimate in the refs section,
/// and refs are already checked verbatim against the context.
fn fidelity_additions(clean: &str, transcript: &str, structured: &str, known: &[String]) -> Vec<String> {
    let said = said_set(&[clean, transcript]);
    let known_names = known_set(known);
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for t in name_tokens(structured) {
        if !code_like(&t) {
            continue;
        }
        let v = variants(&t.text);
        // A bare name must be said in full; a path passes on its file name or that name's stem
        // ("config" said -> `src/config.yaml` passes, a bare `config.yaml` does not).
        let ok = if is_path(&t.text) {
            v.iter().any(|x| said.contains(x)) || v.iter().skip(1).any(|x| known_names.contains(x))
        } else {
            said.contains(&v[0])
        };
        if !ok && seen.insert(v[0].clone()) {
            out.push(if t.call { format!("{}()", t.text) } else { t.text });
        }
    }
    let mut nums = numbers_said_readings(clean);
    nums.extend(numbers_said_readings(transcript));
    for v in known {
        nums.extend(numbers_said_readings(v));
    }
    for n in bare_numbers(&strip_list_markers(structured)) {
        if !nums.contains(&norm_num(&n)) && seen.insert(n.clone()) {
            out.push(n);
        }
    }
    out
}

/// CJK ideograph ranges (the check is only for list-marker boundaries).
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

/// Byte length of a leading list marker (`1.`, `2)`, `3）`, `4、`), if any. Only 1–2 digits count:
/// `2026.` is a year followed by a period, not a list number. `.` is a marker before whitespace, a
/// CJK character or the end of the line, but not before a digit (a decimal such as `3.5`).
fn list_marker_len(body: &str) -> Option<usize> {
    let digits = body.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let rest = &body[digits..];
    let m = rest.chars().next()?;
    if !matches!(m, '.' | ')' | '）' | '、') {
        return None;
    }
    let after = &rest[m.len_utf8()..];
    if m == '.' && !(after.is_empty() || after.starts_with(|c: char| c.is_whitespace() || is_cjk(c))) {
        return None;
    }
    Some(digits + m.len_utf8())
}

/// The text without list markers the model writes at line start (`1.`, `2)`, `3）`, `4、`):
/// numbering is formatting, not a number the speaker said.
fn strip_list_markers(text: &str) -> String {
    text.lines()
        .map(|line| {
            let body = line.trim_start();
            match list_marker_len(body) {
                Some(n) => &body[n..],
                None => line,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Code-like names the speaker said (in the clean text) that the structured body lost.
fn fidelity_drops(clean: &str, structured: &str) -> Vec<String> {
    let have = structured.to_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for t in name_tokens(clean) {
        if !code_like(&t) {
            continue;
        }
        let v = variants(&t.text);
        if !v.iter().any(|x| have.contains(x.as_str())) && seen.insert(v[0].clone()) {
            out.push(t.text);
        }
    }
    out
}

/// The fidelity rule on top of `postprocess_struct` (which, like the Python original, only reports with
/// its own, much stricter word rules). The check is recomputed with the code-like-token rules above:
/// when the structured body adds names the speaker never said, or drops ones they did say, the result is
/// marked `suspect` with the names in `additions` / `drops`. The structured text is kept; the UI warns
/// and copies the clean version by default. Hard fallbacks (bad json, empty, ratio) are untouched.
/// `transcript` is the hotword-fixed transcript; `known` the context hotwords.
pub fn enforce_fidelity(mut out: StructOut, transcript: &str, known: &[String]) -> StructOut {
    if out.fallback.is_none() {
        out.additions = fidelity_additions(&out.clean, transcript, &out.structured, known);
        out.drops = fidelity_drops(&out.clean, &out.structured);
        out.suspect = !out.additions.is_empty() || !out.drops.is_empty();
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

fn parse_json_lenient(raw: &str) -> Option<Value> {
    serde_json::from_str(raw.trim()).ok().or_else(|| serde_json::from_str(&clean_output(raw)).ok())
}

/// Raw `{clean, output}` JSON of a non-agent template -> result. Same clean
/// checks as the agent path (empty / ratio fall back to the transcript); no
/// refs, no fidelity check, no short-input rule. A missing output falls back to
/// the clean text. `id` "plain" gives a clean-only result (template "none").
pub fn postprocess_template(text: &str, raw: &str, id: &str) -> StructOut {
    let Some(data) = parse_json_lenient(raw) else {
        return fallback_out(text, Fallback::BadJson);
    };
    let field = |k: &str| data.as_object().and_then(|o| o.get(k)).and_then(Value::as_str).map(|s| s.trim().to_string());
    let Some(clean) = field("clean") else {
        return fallback_out(text, Fallback::BadJson);
    };
    if clean.is_empty() {
        return fallback_out(text, Fallback::Empty);
    }
    if !ratio_ok(text, &clean) {
        return fallback_out(text, Fallback::Ratio);
    }
    let (clean, false_start) = crate::text::rules::collapse_false_starts(&clean);
    let plain = id == crate::template::PLAIN;
    let output = if plain { String::new() } else { field("output").map(|o| unwrap_nested_output(&o)).unwrap_or_default() };
    StructOut {
        structured: if output.is_empty() { clean.clone() } else { output },
        clean,
        template: if plain { "none".to_string() } else { id.to_string() },
        refs: Vec::new(),
        fallback: None,
        additions: Vec::new(),
        drops: Vec::new(),
        suspect: false,
        false_start,
    }
}

/// Some replies double-wrap: the `output` string is itself `{"output": "..."}`. Returns the inner text.
fn unwrap_nested_output(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('{') {
        if let Some(inner) = serde_json::from_str::<Value>(t)
            .ok()
            .and_then(|v| v.get("output").and_then(Value::as_str).map(|x| x.trim().to_string()))
        {
            return inner;
        }
    }
    t.to_string()
}

/// The `output` field of a template / language switch reply; None when missing or empty.
pub fn parse_output(raw: &str) -> Option<String> {
    let data = parse_json_lenient(raw)?;
    let out = unwrap_nested_output(data.get("output")?.as_str()?);
    (!out.is_empty()).then_some(out)
}

// ---- deterministic tidy-up of template output (non-agent) ----

const HEADING_WORDS: [&str; 14] = [
    "background", "what i tried", "what i've tried", "question", "questions", "context", "details",
    "背景", "我尝试过的", "我尝试过的方法", "已尝试", "问题", "具体问题", "详情",
];

/// `Some((name, rest))` when the line is a heading: `# x`, `**x**`, or a known heading word,
/// optionally followed by `:`/`：` and inline text. `rest` is the inline text.
fn heading_of(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(m) = Regex::new(r"^#{1,6}\s+(.+?)\s*#*$").unwrap().captures(t) {
        return Some((m[1].trim_matches('*').trim().to_string(), String::new()));
    }
    if let Some(m) = Regex::new(r"^\*\*(.+?)\*\*\s*[:：]?\s*(.*)$").unwrap().captures(t) {
        return Some((m[1].trim().trim_end_matches([':', '：']).to_string(), m[2].to_string()));
    }
    let (name, rest) = match t.find([':', '：']) {
        Some(i) => (t[..i].trim(), t[i..].trim_start_matches([':', '：']).trim()),
        None => (t, ""),
    };
    HEADING_WORDS.contains(&name.to_lowercase().as_str()).then(|| (name.to_string(), rest.to_string()))
}

/// Nothing but punctuation, brackets, or a "no content" word.
fn is_placeholder(s: &str) -> bool {
    let core: String = s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    ["", "na", "none", "nil", "null", "tbd", "无", "暂无", "没有", "略"].contains(&core.as_str())
}

/// Drops headings whose section is empty or only placeholders (`N/A`, `无`, `[...]`, `-`).
/// The first non-empty line (the title) is never dropped; an output with fewer than two
/// headings is left as is.
fn drop_empty_sections(out: &str) -> String {
    let lines: Vec<&str> = out.lines().collect();
    let first = lines.iter().position(|l| !l.trim().is_empty());
    // Fence lines and everything between them are code: never headings, never dropped.
    let mut fenced = vec![false; lines.len()];
    let mut inside = false;
    for (i, l) in lines.iter().enumerate() {
        if l.trim_start().starts_with("```") {
            fenced[i] = true;
            inside = !inside;
        } else {
            fenced[i] = inside;
        }
    }
    let heads: Vec<usize> = (0..lines.len())
        .filter(|&i| Some(i) != first && !fenced[i] && heading_of(lines[i]).is_some())
        .collect();
    if heads.len() < 2 {
        return out.to_string();
    }
    let mut drop = vec![false; lines.len()];
    for (k, &h) in heads.iter().enumerate() {
        let end = heads.get(k + 1).copied().unwrap_or(lines.len());
        let (_, rest) = heading_of(lines[h]).unwrap();
        if is_placeholder(&rest) && (h + 1..end).all(|i| !fenced[i] && is_placeholder(lines[i])) {
            (h..end).for_each(|i| drop[i] = true);
        }
    }
    if !drop.iter().any(|d| *d) {
        return out.to_string();
    }
    let kept: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| !drop[*i]).map(|(_, l)| *l).collect();
    let mut res: Vec<&str> = Vec::new();
    for l in kept {
        if l.trim().is_empty() && res.last().is_none_or(|p| p.trim().is_empty()) {
            continue;
        }
        res.push(l);
    }
    res.join("\n").trim_end().to_string()
}

/// A greeting in the wrong language ("Hi," in a Chinese output, "您好：" in an English one).
/// Only the first non-empty line is looked at (the first one after a Subject/主题 line).
fn fix_greeting(out: &str, lang: crate::prompt::lang::Lang) -> String {
    use crate::prompt::lang::Lang;
    let mut lines: Vec<String> = out.lines().map(str::to_string).collect();
    let mut nonempty = (0..lines.len()).filter(|&i| !lines[i].trim().is_empty());
    let Some(mut i) = nonempty.next() else { return out.to_string() };
    if Regex::new(r"(?i)^(subject|主题)\s*[:：]").unwrap().is_match(lines[i].trim()) {
        let Some(n) = nonempty.next() else { return out.to_string() };
        i = n;
    }
    let t = lines[i].trim().to_string();
    let group = |n: &str| ["all", "everyone", "everybody", "team", "folks", "all,"].contains(&n.to_lowercase().as_str());
    let new = match lang {
        Lang::Zh => {
            let re = Regex::new(r"^(Hi|Hello|Hey|Dear)(?:\s+([A-Za-z][A-Za-z .'-]*?))?\s*[,:]?\s*$").unwrap();
            let Some(m) = re.captures(&t) else { return out.to_string() };
            let name = m.get(2).map(|x| x.as_str().trim()).unwrap_or("");
            match (m[1].to_lowercase().as_str(), name.is_empty(), group(name)) {
                (_, false, true) => "大家好，".to_string(),
                ("dear", true, _) => "您好：".to_string(),
                ("dear", false, _) => format!("尊敬的{name}："),
                (_, true, _) => "你好，".to_string(),
                (_, false, _) => format!("{name} 你好，"),
            }
        }
        Lang::En => {
            if Regex::new(r"^大家好\s*[，,:：!！]?$").unwrap().is_match(&t) {
                "Hi all,".to_string()
            } else if let Some(m) = Regex::new(r"^尊敬的\s*(.+?)\s*[，,:：]?$").unwrap().captures(&t) {
                format!("Dear {},", &m[1])
            } else if let Some(m) = Regex::new(
                r"^([^\sA-Za-z，,:：]{1,10}|[A-Z][A-Za-z.'-]*(?: [A-Z][A-Za-z.'-]*)*)?\s*[，,]?\s*(?:你好|您好)\s*[，,:：!！]?$",
            )
            .unwrap()
            .captures(&t)
            {
                let name = m.get(1).map(|x| x.as_str().trim()).unwrap_or("");
                if name.is_empty() { "Hi,".to_string() } else { format!("Hi {name},") }
            } else {
                return out.to_string();
            }
        }
    };
    lines[i] = new;
    lines.join("\n")
}

/// Post-processing of a non-agent template's output text for the target language.
pub fn tidy_output(out: &str, lang: crate::prompt::lang::Lang) -> String {
    fix_greeting(&drop_empty_sections(out), lang)
}

#[cfg(test)]
mod tidy_tests {
    use super::*;
    use crate::prompt::lang::Lang;

    #[test]
    fn empty_sections_dropped() {
        let o = "Title here\n\nBackground\n\nWhat I tried\n\nQuestion\n\n1. Why?\n2. How?";
        assert_eq!(tidy_output(o, Lang::En), "Title here\n\nQuestion\n\n1. Why?\n2. How?");
        let o = "Title\n\nBackground\nHW3 q2\n\nWhat I tried\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), "Title\n\nBackground\nHW3 q2\n\nQuestion\nWhy?");
    }

    #[test]
    fn non_empty_kept_and_styles() {
        let o = "Title\n\n**Background**\nHW3\n\n**What I tried**\nprint\n\n**Question**\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), o);
        let o = "Title\n\n## Background\n\n## Question\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), "Title\n\n## Question\nWhy?");
    }

    #[test]
    fn zh_and_placeholders() {
        let o = "快速排序为什么慢？\n\n背景\n今天课上讲的\n\n我尝试过的\n无\n\n问题\n为什么？";
        assert_eq!(tidy_output(o, Lang::Zh), "快速排序为什么慢？\n\n背景\n今天课上讲的\n\n问题\n为什么？");
        let o = "T\n\nBackground\n[...]\n\nWhat I tried: N/A\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), "T\n\nQuestion\nWhy?");
        let o = "T\n\n我尝试过的：无\n\n问题：为什么？";
        assert_eq!(tidy_output(o, Lang::Zh), "T\n\n问题：为什么？");
    }

    #[test]
    fn single_section_and_title_intact() {
        let o = "Title\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), o);
        let o = "Question\n\nBackground\n\nQuestion\nWhy?";
        assert!(tidy_output(o, Lang::En).starts_with("Question\n"));
    }

    #[test]
    fn greeting_language() {
        let zh = "主题：回复\n\nHi,\n\n我对职位感兴趣。\n\n[你的名字]";
        assert_eq!(tidy_output(zh, Lang::Zh), "主题：回复\n\n你好，\n\n我对职位感兴趣。\n\n[你的名字]");
        assert_eq!(tidy_output("Hello David,\n\n正文", Lang::Zh), "David 你好，\n\n正文");
        assert_eq!(tidy_output("Dear Dr. Smith,\n\n正文", Lang::Zh), "尊敬的Dr. Smith：\n\n正文");
        assert_eq!(tidy_output("您好：\n\nBody", Lang::En), "Hi,\n\nBody");
        assert_eq!(tidy_output("David 你好，\n\nBody", Lang::En), "Hi David,\n\nBody");
        assert_eq!(tidy_output("尊敬的李老师：\n\nBody", Lang::En), "Dear 李老师,\n\nBody");
        assert_eq!(tidy_output("Hi John,\n\nBody", Lang::En), "Hi John,\n\nBody");
        assert_eq!(tidy_output("老师，您好：\n\n正文", Lang::Zh), "老师，您好：\n\n正文");
    }

    #[test]
    fn hashtags_are_not_headings() {
        let o = "Excited to share my project.\n\nIt was a great ride.\n\n#AI\n#Jobs";
        assert_eq!(tidy_output(o, Lang::En), o);
        let o = "Post\n\nBackground\n\n#AI\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), o);
    }

    #[test]
    fn fenced_code_survives() {
        let o = "Title\n\nBackground\nRunning:\n\n```bash\n# build it\ncargo build\n```\n\nWhat I tried\n\nQuestion\nWhy?";
        let want = "Title\n\nBackground\nRunning:\n\n```bash\n# build it\ncargo build\n```\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o, Lang::En), want);
        let o2 = "Title\n\nBackground\n```\n#\n```\n\nQuestion\nWhy?";
        assert_eq!(tidy_output(o2, Lang::En), o2);
    }

    #[test]
    fn greeting_word_boundaries_and_position() {
        assert_eq!(tidy_output("History of sorting\n\n正文", Lang::Zh), "History of sorting\n\n正文");
        assert_eq!(tidy_output("Dearborn office\n\n正文", Lang::Zh), "Dearborn office\n\n正文");
        assert_eq!(tidy_output("Hiking trip\n\n正文", Lang::Zh), "Hiking trip\n\n正文");
        // only the first line: a later "Hi," is left alone
        assert_eq!(tidy_output("正文第一句\n\nHi,\n\n后面", Lang::Zh), "正文第一句\n\nHi,\n\n后面");
    }

    #[test]
    fn group_greetings_both_directions() {
        assert_eq!(tidy_output("Hi all,\n\n正文", Lang::Zh), "大家好，\n\n正文");
        assert_eq!(tidy_output("Hello team,\n\n正文", Lang::Zh), "大家好，\n\n正文");
        assert_eq!(tidy_output("Hi everyone,\n\n正文", Lang::Zh), "大家好，\n\n正文");
        assert_eq!(tidy_output("大家好，\n\nBody", Lang::En), "Hi all,\n\nBody");
    }

    #[test]
    fn mid_sentence_nihao_untouched() {
        assert_eq!(tidy_output("I said 你好", Lang::En), "I said 你好");
        assert_eq!(tidy_output("He greeted me with 你好.\n\nBody", Lang::En), "He greeted me with 你好.\n\nBody");
    }
}
