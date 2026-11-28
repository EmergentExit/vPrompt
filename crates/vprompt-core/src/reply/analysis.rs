//! Analysis result `{intent, kind, risk:{level,reason}, replies:[{stance,text,reason,analysis}]}`:
//! JSON schemas, parsing and validation, and the privacy-safe log line.
//!
//! Stance slots: the model classifies the message (`kind`); each kind has a
//! fixed plan of stances (`Kind::plan`), and on llama-server the grammar pins
//! the stance of every reply to that plan, so the model only fills the slots.

use serde_json::{Value, json};

/// Replies the model must return.
pub const MIN_REPLIES: usize = 3;
pub const MAX_REPLIES: usize = 4;
pub const RISK_LEVELS: [&str; 3] = ["low", "medium", "high"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

impl RiskLevel {
    pub fn parse(s: &str) -> Option<RiskLevel> {
        match s.trim().to_lowercase().as_str() {
            "low" => Some(RiskLevel::Low),
            "medium" => Some(RiskLevel::Medium),
            "high" => Some(RiskLevel::High),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            RiskLevel::Low => "low",
            RiskLevel::Medium => "medium",
            RiskLevel::High => "high",
        }
    }
    /// One letter for the log line.
    pub fn letter(self) -> &'static str {
        match self {
            RiskLevel::Low => "l",
            RiskLevel::Medium => "m",
            RiskLevel::High => "h",
        }
    }
}

/// What a reply does (one slot of a plan).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stance {
    /// Say yes / do it.
    Accept,
    /// Yes, if a stated condition holds.
    Conditional,
    /// Ask for time to check, reply by a set time.
    Defer,
    /// Decline politely or redirect (other time, scope, person, priority).
    Pushback,
    /// Give the asked information.
    Answer,
    /// Ask one concrete question the message left open.
    Clarify,
    /// Own a mistake and say how it gets fixed.
    Own,
    /// Short acknowledgement or thanks, no commitment.
    Acknowledge,
    /// Acknowledge and name one concrete next step.
    Next,
}

pub const STANCES: [Stance; 9] = [
    Stance::Accept,
    Stance::Conditional,
    Stance::Defer,
    Stance::Pushback,
    Stance::Answer,
    Stance::Clarify,
    Stance::Own,
    Stance::Acknowledge,
    Stance::Next,
];

impl Stance {
    pub fn as_str(self) -> &'static str {
        match self {
            Stance::Accept => "accept",
            Stance::Conditional => "conditional",
            Stance::Defer => "defer",
            Stance::Pushback => "pushback",
            Stance::Answer => "answer",
            Stance::Clarify => "clarify",
            Stance::Own => "own",
            Stance::Acknowledge => "acknowledge",
            Stance::Next => "next",
        }
    }
    pub fn parse(s: &str) -> Option<Stance> {
        let s = s.trim().to_lowercase();
        STANCES.into_iter().find(|x| x.as_str() == s)
    }
}

/// What the message is, which decides the plan of stances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Asks you to do something, commit, attend or accept a deadline.
    Ask,
    /// Asks for status, facts or an answer.
    Question,
    /// Unclear what is wanted.
    Vague,
    /// Information, praise or thanks; no decision needed.
    Fyi,
    /// Criticism, a reported mistake, "what happened?".
    Criticism,
}

pub const KINDS: [Kind; 5] = [Kind::Ask, Kind::Question, Kind::Vague, Kind::Fyi, Kind::Criticism];

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Ask => "ask",
            Kind::Question => "question",
            Kind::Vague => "vague",
            Kind::Fyi => "fyi",
            Kind::Criticism => "criticism",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        let s = s.trim().to_lowercase();
        KINDS.into_iter().find(|x| x.as_str() == s)
    }
    /// The plan for a message: a vague `ask` (see `quality::is_vague`) gets a
    /// Clarify slot instead of Pushback.
    pub fn plan_for(self, vague: bool) -> &'static [Stance] {
        use Stance::*;
        match (self, vague) {
            (Kind::Ask, true) => &[Accept, Conditional, Defer, Clarify],
            _ => self.plan(),
        }
    }

    /// The stances of the replies, in order (3 or 4, all different).
    pub fn plan(self) -> &'static [Stance] {
        use Stance::*;
        match self {
            Kind::Ask => &[Accept, Conditional, Defer, Pushback],
            Kind::Question => &[Answer, Defer, Clarify],
            Kind::Vague => &[Clarify, Accept, Defer],
            Kind::Fyi => &[Acknowledge, Next, Clarify],
            Kind::Criticism => &[Own, Defer, Clarify],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Risk {
    pub level: RiskLevel,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyOption {
    /// The slot this reply fills (None when the model sent no valid stance).
    pub stance: Option<Stance>,
    pub text: String,
    pub reason: String,
    pub analysis: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub intent: String,
    pub kind: Option<Kind>,
    pub risk: Risk,
    pub replies: Vec<ReplyOption>,
}

/// Where the analysed message came from (log line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    TeamsUia,
    Selection,
    None,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::TeamsUia => "teams_uia",
            Source::Selection => "selection",
            Source::None => "none",
        }
    }
}

/// One reply of the analysis schema. `lean` (local models) leaves out the
/// `analysis` sentence: at ~20 tokens/s on a CPU it costs several seconds.
fn reply_item(stance: Value, lean: bool) -> Value {
    if lean {
        return json!({
            "type": "object",
            "properties": {
                "stance": stance,
                "text": {"type": "string"},
                "reason": {"type": "string"},
            },
            "required": ["stance", "text", "reason"],
            "additionalProperties": false,
        });
    }
    json!({
        "type": "object",
        "properties": {
            "stance": stance,
            "text": {"type": "string"},
            "reason": {"type": "string"},
            "analysis": {"type": "string"},
        },
        "required": ["stance", "text", "reason", "analysis"],
        "additionalProperties": false,
    })
}

fn analysis_object(kind: Value, replies: Value, replies_first: bool) -> Value {
    let risk = json!({
        "type": "object",
        "properties": {
            "level": {"type": "string", "enum": RISK_LEVELS},
            "reason": {"type": "string"},
        },
        "required": ["level", "reason"],
        "additionalProperties": false,
    });
    if replies_first {
        return json!({
            "type": "object",
            "properties": {"kind": kind, "replies": replies, "intent": {"type": "string"}, "risk": risk},
            "required": ["kind", "replies", "intent", "risk"],
            "additionalProperties": false,
        });
    }
    json!({
        "type": "object",
        "properties": {"intent": {"type": "string"}, "risk": risk, "kind": kind, "replies": replies},
        "required": ["intent", "risk", "kind", "replies"],
        "additionalProperties": false,
    })
}

/// Analysis output schema. Every object has all properties required and
/// `additionalProperties: false`.
/// - `bounded == false` (OpenAI strict structured outputs): `kind` and each
///   `stance` are enums; the parser and the quality pass check the rest.
/// - `bounded == true` (llama-server grammar): one alternative per kind whose
///   `replies` is a tuple with the stances of `Kind::plan` as constants, so the
///   model picks the kind and then fills the slots in order. Its replies are
///   lean (no `analysis`, see `reply_item`) and come first, before `intent`
///   and `risk`, so the first one can be shown after ~2 s on a CPU.
/// `vague`: the message is a vague request (`Kind::plan_for`).
pub fn analysis_schema(bounded: bool, vague: bool) -> Value {
    if !bounded {
        return analysis_object(
            json!({"type": "string", "enum": KINDS.map(Kind::as_str)}),
            json!({"type": "array", "items": reply_item(json!({"type": "string", "enum": STANCES.map(Stance::as_str)}), false)}),
            false,
        );
    }
    let alts: Vec<Value> = KINDS
        .iter()
        .map(|k| {
            let plan = k.plan_for(vague);
            let items: Vec<Value> =
                plan.iter().map(|s| reply_item(json!({"type": "string", "const": s.as_str()}), true)).collect();
            analysis_object(
                json!({"type": "string", "const": k.as_str()}),
                json!({"type": "array", "prefixItems": items, "minItems": plan.len(), "maxItems": plan.len()}),
                true,
            )
        })
        .collect();
    json!({"anyOf": alts})
}

/// One reply option for a given slot (the repair call): `{text, reason, analysis}`.
pub fn option_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "text": {"type": "string"},
            "reason": {"type": "string"},
            "analysis": {"type": "string"},
        },
        "required": ["text", "reason", "analysis"],
        "additionalProperties": false,
    })
}

/// Rewrite output schema: `{text}`.
pub fn rewrite_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
        "additionalProperties": false,
    })
}

/// The JSON object in `raw`: the whole text, else from the first `{` to the last `}`
/// (code fences and chatter around it are ignored).
fn json_object(raw: &str) -> Option<Value> {
    let t = raw.trim();
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let (a, b) = (t.find('{')?, t.rfind('}')?);
    if b <= a {
        return None;
    }
    match serde_json::from_str::<Value>(&t[a..=b]) {
        Ok(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// Parses and validates a model reply. Tolerates code fences and text around
/// the JSON object. Replies with empty text or a duplicate text are dropped;
/// fewer than `MIN_REPLIES` is an error, more than `MAX_REPLIES` are cut.
pub fn parse_analysis(raw: &str) -> Result<Analysis, String> {
    let v = json_object(raw).ok_or_else(|| "analysis: no JSON object".to_string())?;
    let intent = str_field(&v, "intent");
    if intent.is_empty() {
        return Err("analysis: empty intent".into());
    }
    let risk = v.get("risk").ok_or_else(|| "analysis: no risk".to_string())?;
    let level = risk
        .get("level")
        .and_then(Value::as_str)
        .and_then(RiskLevel::parse)
        .ok_or_else(|| "analysis: bad risk level".to_string())?;
    let risk = Risk { level, reason: str_field(risk, "reason") };
    let items = v.get("replies").and_then(Value::as_array).ok_or_else(|| "analysis: no replies".to_string())?;
    let mut replies: Vec<ReplyOption> = Vec::new();
    for it in items {
        let text = str_field(it, "text");
        if text.is_empty() || replies.iter().any(|r| r.text == text) {
            continue;
        }
        replies.push(ReplyOption {
            stance: it.get("stance").and_then(Value::as_str).and_then(Stance::parse),
            text,
            reason: str_field(it, "reason"),
            analysis: str_field(it, "analysis"),
        });
    }
    if replies.len() < MIN_REPLIES {
        return Err(format!("analysis: {} usable replies (need {MIN_REPLIES})", replies.len()));
    }
    replies.truncate(MAX_REPLIES);
    let kind = v.get("kind").and_then(Value::as_str).and_then(Kind::parse);
    Ok(Analysis { intent, kind, risk, replies })
}

/// What a still-streaming analysis already holds: the fields that are
/// complete so far and every reply object that is closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialAnalysis {
    pub intent: Option<String>,
    pub risk: Option<Risk>,
    pub replies: Vec<ReplyOption>,
}

/// Reads a prefix of the analysis JSON (compact or pretty-printed). Strings
/// may contain braces, brackets and escaped quotes; an unfinished field or
/// reply is left out, so every value returned is final.
pub fn partial_analysis(raw: &str) -> PartialAnalysis {
    let mut out = PartialAnalysis::default();
    let Some(start) = raw.find('{') else { return out };
    let b = raw.as_bytes();
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    let mut str_start = 0;
    let mut last_comma: Option<usize> = None; // last ',' at depth 1
    let mut replies_key: Option<usize> = None;
    let mut reply_start: Option<usize> = None;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut closed_at: Option<usize> = None; // the top-level object's '}'

    for i in start..b.len() {
        let c = b[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
                // A depth-1 key: the string is followed by ':'.
                if depth == 1 && replies_key.is_none() && &raw[str_start..=i] == "\"replies\"" {
                    let rest = raw[i + 1..].trim_start();
                    if rest.starts_with(':') {
                        replies_key = Some(str_start);
                    }
                }
            }
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                str_start = i;
            }
            b'{' | b'[' => {
                depth += 1;
                if c == b'{' && depth == 3 && replies_key.is_some() {
                    reply_start = Some(i);
                }
            }
            b'}' | b']' => {
                if c == b'}'
                    && depth == 3
                    && let Some(s) = reply_start.take()
                {
                    spans.push((s, i));
                }
                if c == b'}' && depth == 1 && closed_at.is_none() {
                    closed_at = Some(i);
                }
                depth = depth.saturating_sub(1);
            }
            b',' if depth == 1 => last_comma = Some(i),
            _ => {}
        }
    }
    // The top-level fields up to the last top-level comma, closed (with the
    // replies-first order this includes the closed replies array).
    let head = match (closed_at, last_comma.or(replies_key)) {
        (Some(end), _) => Some(raw[start..=end].to_string()),
        (None, Some(end)) => Some(format!("{}}}", raw[start..end].trim_end().trim_end_matches(','))),
        (None, None) => None,
    };
    if let Some(head) = head
        && let Ok(v) = serde_json::from_str::<Value>(&head)
    {
        let intent = str_field(&v, "intent");
        out.intent = (!intent.is_empty()).then_some(intent);
        out.risk = v.get("risk").and_then(|r| {
            let level = r.get("level").and_then(Value::as_str).and_then(RiskLevel::parse)?;
            Some(Risk { level, reason: str_field(r, "reason") })
        });
    }
    for (s, e) in spans {
        let Ok(it) = serde_json::from_str::<Value>(&raw[s..=e]) else { continue };
        let text = str_field(&it, "text");
        if text.is_empty() || out.replies.iter().any(|r| r.text == text) {
            continue;
        }
        out.replies.push(ReplyOption {
            stance: it.get("stance").and_then(Value::as_str).and_then(Stance::parse),
            text,
            reason: str_field(&it, "reason"),
            analysis: str_field(&it, "analysis"),
        });
    }
    out.replies.truncate(MAX_REPLIES);
    out
}

/// A repaired option for `stance`; Err when the text is missing or empty.
pub fn parse_option(raw: &str, stance: Option<Stance>) -> Result<ReplyOption, String> {
    let v = json_object(raw).ok_or_else(|| "option: no JSON object".to_string())?;
    let text = str_field(&v, "text");
    if text.is_empty() {
        return Err("option: empty text".into());
    }
    Ok(ReplyOption { stance, text, reason: str_field(&v, "reason"), analysis: str_field(&v, "analysis") })
}

/// The `text` of a rewrite reply; Err when missing or empty.
pub fn parse_rewrite(raw: &str) -> Result<String, String> {
    let v = json_object(raw).ok_or_else(|| "rewrite: no JSON object".to_string())?;
    let text = str_field(&v, "text");
    if text.is_empty() {
        return Err("rewrite: empty text".into());
    }
    Ok(text)
}

/// The one log line per analysis. Never contains message or reply text:
/// `reply_assist: source=<teams_uia|selection|none> msgs=<n> risk=<l|m|h> choices=<n> ms=<t>`.
pub fn reply_line(source: Source, msgs: usize, risk: Option<RiskLevel>, choices: usize, ms: u128) -> String {
    format!(
        "reply_assist: source={} msgs={msgs} risk={} choices={choices} ms={ms}",
        source.as_str(),
        risk.map(RiskLevel::letter).unwrap_or("na")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Value {
        json!({"text": text, "reason": "稳妥", "analysis": "对方会知道你在跟进。"})
    }

    fn raw(level: &str, replies: Vec<Value>) -> String {
        json!({"intent": "确认周五能否上线", "risk": {"level": level, "reason": "涉及对客户的承诺"}, "replies": replies})
            .to_string()
    }

    #[test]
    fn three_and_four_replies_are_valid() {
        let a = parse_analysis(&raw("high", vec![reply("能"), reply("能，但需要[条件]"), reply("我[时间]前确认")])).unwrap();
        assert_eq!(a.intent, "确认周五能否上线");
        assert_eq!(a.risk.level, RiskLevel::High);
        assert_eq!(a.risk.reason, "涉及对客户的承诺");
        assert_eq!(a.replies.len(), 3);
        assert_eq!(a.replies[1].text, "能，但需要[条件]");
        assert_eq!(a.replies[0].reason, "稳妥");
        let a = parse_analysis(&raw("low", vec![reply("a"), reply("b"), reply("c"), reply("d")])).unwrap();
        assert_eq!(a.replies.len(), 4);
    }

    #[test]
    fn too_few_replies_is_an_error_and_extra_ones_are_cut() {
        let e = parse_analysis(&raw("low", vec![reply("a"), reply("b")])).unwrap_err();
        assert!(e.contains("replies"), "{e}");
        let a = parse_analysis(&raw("low", vec![reply("a"), reply("b"), reply("c"), reply("d"), reply("e")])).unwrap();
        assert_eq!(a.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn empty_and_duplicate_replies_do_not_count() {
        let e = parse_analysis(&raw("low", vec![reply("a"), reply("  "), reply("a "), reply("b")])).unwrap_err();
        assert!(e.contains("replies"), "{e}");
        let a = parse_analysis(&raw("low", vec![reply("a"), reply(""), reply("b"), reply("c")])).unwrap();
        assert_eq!(a.replies.len(), 3);
    }

    #[test]
    fn risk_levels_are_checked() {
        for (l, want) in [("low", RiskLevel::Low), ("Medium", RiskLevel::Medium), (" HIGH ", RiskLevel::High)] {
            assert_eq!(parse_analysis(&raw(l, vec![reply("a"), reply("b"), reply("c")])).unwrap().risk.level, want);
        }
        assert!(parse_analysis(&raw("severe", vec![reply("a"), reply("b"), reply("c")])).unwrap_err().contains("risk"));
        assert_eq!(RiskLevel::parse("med"), None);
        assert_eq!(RiskLevel::High.letter(), "h");
    }

    #[test]
    fn missing_intent_or_bad_json_is_an_error() {
        let mut v: Value = serde_json::from_str(&raw("low", vec![reply("a"), reply("b"), reply("c")])).unwrap();
        v["intent"] = json!(" ");
        assert!(parse_analysis(&v.to_string()).unwrap_err().contains("intent"));
        assert!(parse_analysis("{not json").is_err());
        assert!(parse_analysis("").is_err());
        assert!(parse_analysis(r#"{"intent":"x","risk":{"level":"low","reason":"r"}}"#).is_err());
    }

    #[test]
    fn code_fences_and_surrounding_text_are_tolerated() {
        let body = raw("medium", vec![reply("a"), reply("b"), reply("c")]);
        let fenced = format!("```json\n{body}\n```");
        assert_eq!(parse_analysis(&fenced).unwrap().replies.len(), 3);
        let chatty = format!("Here you go:\n{body}\nThanks");
        assert_eq!(parse_analysis(&chatty).unwrap().risk.level, RiskLevel::Medium);
    }

    #[test]
    fn the_cloud_schema_is_strict_compatible_and_flat() {
        let s = analysis_schema(false, false);
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(s["required"], json!(["intent", "risk", "kind", "replies"]));
        assert_eq!(s["properties"]["kind"]["enum"], json!(KINDS.map(Kind::as_str)));
        assert_eq!(s["properties"]["risk"]["additionalProperties"], json!(false));
        assert_eq!(s["properties"]["risk"]["required"], json!(["level", "reason"]));
        assert_eq!(s["properties"]["risk"]["properties"]["level"]["enum"], json!(RISK_LEVELS));
        let item = &s["properties"]["replies"]["items"];
        assert_eq!(item["additionalProperties"], json!(false));
        assert_eq!(item["required"], json!(["stance", "text", "reason", "analysis"]));
        assert_eq!(item["properties"]["stance"]["enum"], json!(STANCES.map(Stance::as_str)));
        assert!(s["properties"]["replies"].get("minItems").is_none());
        assert!(s.get("anyOf").is_none());
        let r = rewrite_schema();
        assert_eq!(r["required"], json!(["text"]));
        assert_eq!(r["additionalProperties"], json!(false));
        let o = option_schema();
        assert_eq!(o["required"], json!(["text", "reason", "analysis"]));
        assert_eq!(o["additionalProperties"], json!(false));
    }

    #[test]
    fn every_kind_has_a_plan_of_three_or_four_distinct_stances() {
        for k in KINDS {
            assert_eq!(Kind::parse(k.as_str()), Some(k));
            let p = k.plan();
            assert!((MIN_REPLIES..=MAX_REPLIES).contains(&p.len()), "{k:?}");
            for (i, s) in p.iter().enumerate() {
                assert!(!p[..i].contains(s), "{k:?} repeats {s:?}");
            }
        }
        for s in STANCES {
            assert_eq!(Stance::parse(s.as_str()), Some(s));
            assert!(KINDS.iter().any(|k| k.plan().contains(&s)), "{s:?} is in no plan");
        }
        assert_eq!(Kind::Ask.plan(), &[Stance::Accept, Stance::Conditional, Stance::Defer, Stance::Pushback]);
        assert_eq!(Kind::Fyi.plan()[0], Stance::Acknowledge);
        assert_eq!(Stance::parse(" Defer "), Some(Stance::Defer));
        assert_eq!(Stance::parse("maybe"), None);
    }

    #[test]
    fn a_vague_ask_gets_a_clarify_slot_instead_of_pushback() {
        assert_eq!(Kind::Ask.plan_for(true), &[Stance::Accept, Stance::Conditional, Stance::Defer, Stance::Clarify]);
        assert_eq!(Kind::Ask.plan_for(false), Kind::Ask.plan());
        for k in [Kind::Question, Kind::Vague, Kind::Fyi, Kind::Criticism] {
            assert_eq!(k.plan_for(true), k.plan());
        }
        let b = analysis_schema(true, true);
        let ask = &b["anyOf"][0];
        assert_eq!(ask["properties"]["kind"]["const"], json!("ask"));
        assert_eq!(ask["properties"]["replies"]["prefixItems"][3]["properties"]["stance"]["const"], json!("clarify"));
        assert_eq!(analysis_schema(false, true), analysis_schema(false, false), "the cloud schema is flat either way");
    }

    #[test]
    fn kind_and_stances_are_parsed() {
        let mut v: Value = serde_json::from_str(&raw("high", vec![reply("能"), reply("能，但需要[条件]"), reply("我[时间]前确认")])).unwrap();
        assert_eq!(parse_analysis(&v.to_string()).unwrap().kind, None);
        v["kind"] = json!("ask");
        v["replies"][0]["stance"] = json!("accept");
        v["replies"][1]["stance"] = json!("conditional");
        v["replies"][2]["stance"] = json!("nonsense");
        let a = parse_analysis(&v.to_string()).unwrap();
        assert_eq!(a.kind, Some(Kind::Ask));
        assert_eq!(a.replies[0].stance, Some(Stance::Accept));
        assert_eq!(a.replies[1].stance, Some(Stance::Conditional));
        assert_eq!(a.replies[2].stance, None);
    }

    #[test]
    fn the_local_schema_pins_the_stances_of_each_kind() {
        let b = analysis_schema(true, false);
        let alts = b["anyOf"].as_array().unwrap();
        assert_eq!(alts.len(), KINDS.len());
        for (alt, k) in alts.iter().zip(KINDS) {
            assert_eq!(alt["additionalProperties"], json!(false));
            assert_eq!(alt["required"], json!(["kind", "replies", "intent", "risk"]), "replies first");
            let order: Vec<&String> = alt["properties"].as_object().unwrap().keys().collect();
            assert_eq!(order, ["kind", "replies", "intent", "risk"]);
            assert_eq!(alt["properties"]["kind"]["const"], json!(k.as_str()));
            let r = &alt["properties"]["replies"];
            let items = r["prefixItems"].as_array().unwrap();
            let stances: Vec<&str> = items.iter().map(|i| i["properties"]["stance"]["const"].as_str().unwrap()).collect();
            assert_eq!(stances, k.plan().iter().map(|s| s.as_str()).collect::<Vec<_>>());
            assert_eq!(r["minItems"], json!(k.plan().len()));
            assert_eq!(r["maxItems"], json!(k.plan().len()));
            assert_eq!(items[0]["required"], json!(["stance", "text", "reason"]), "local replies are lean");
            assert_eq!(items[0]["additionalProperties"], json!(false));
        }
    }

    #[test]
    fn rewrite_reply_is_parsed() {
        assert_eq!(parse_rewrite(r#"{"text":" 好的，我[时间]前回复你。 "}"#).unwrap(), "好的，我[时间]前回复你。");
        assert_eq!(parse_rewrite("```json\n{\"text\":\"ok\"}\n```").unwrap(), "ok");
        assert!(parse_rewrite(r#"{"text":"  "}"#).is_err());
        assert!(parse_rewrite(r#"{"output":"x"}"#).is_err());
        assert!(parse_rewrite("nope").is_err());
    }

    #[test]
    fn log_line_has_the_fields_and_no_text() {
        let line = reply_line(Source::TeamsUia, 7, Some(RiskLevel::Medium), 4, 1234);
        assert_eq!(line, "reply_assist: source=teams_uia msgs=7 risk=m choices=4 ms=1234");
        let line = reply_line(Source::None, 0, None, 0, 5);
        assert_eq!(line, "reply_assist: source=none msgs=0 risk=na choices=0 ms=5");
        assert_eq!(reply_line(Source::Selection, 1, Some(RiskLevel::High), 3, 9), "reply_assist: source=selection msgs=1 risk=h choices=3 ms=9");
    }
    const FULL: &str = r#"{"intent":"问周五能否上线，括号{}和\"引号\"不算","risk":{"level":"high","reason":"对客户的承诺"},"kind":"ask","replies":[{"stance":"accept","text":"好的，周五前上线。","reason":"直接答应"},{"stance":"defer","text":"我确认一下[进度]，[时间]前回复你。","reason":"留余地"},{"stance":"pushback","text":"周五有困难，[原因]，能不能下周一？","reason":"换时间"}]}"#;

    #[test]
    fn a_partial_analysis_has_only_finished_fields_and_replies() {
        let full = partial_analysis(FULL);
        assert_eq!(full.intent.as_deref(), Some("问周五能否上线，括号{}和\"引号\"不算"));
        assert_eq!(full.risk.as_ref().map(|r| r.level), Some(RiskLevel::High));
        assert_eq!(full.replies.len(), 3);
        assert_eq!(full.replies[1].stance, Some(Stance::Defer));
        assert_eq!(full.replies[2].text, "周五有困难，[原因]，能不能下周一？");
        // Every prefix: monotone, and never a value that is not final.
        let mut seen = 0;
        let mut had_intent = false;
        for (i, _) in FULL.char_indices() {
            let p = partial_analysis(&FULL[..i]);
            assert!(p.replies.len() >= seen, "replies never shrink");
            seen = p.replies.len();
            for (k, r) in p.replies.iter().enumerate() {
                assert_eq!(r, &full.replies[k]);
            }
            if let Some(t) = &p.intent {
                assert_eq!(Some(t), full.intent.as_ref());
                had_intent = true;
            } else {
                assert!(!had_intent, "intent never disappears");
            }
            if let Some(r) = &p.risk {
                assert_eq!(Some(r), full.risk.as_ref(), "at {i}");
            }
        }
        // Mid-way through the second reply: one reply, intent and risk known.
        let cut = FULL.find("我确认一下").unwrap();
        let p = partial_analysis(&FULL[..cut]);
        assert_eq!(p.replies.len(), 1);
        assert!(p.intent.is_some() && p.risk.is_some());
        assert_eq!(partial_analysis(""), PartialAnalysis::default());
        assert_eq!(partial_analysis("{\"intent\":\"问周五"), PartialAnalysis::default());
    }

    #[test]
    fn a_replies_first_partial_analysis_is_read_too() {
        let v: Value = serde_json::from_str(FULL).unwrap();
        let first = json!({"kind": v["kind"], "replies": v["replies"], "intent": v["intent"], "risk": v["risk"]}).to_string();
        let full = partial_analysis(&first);
        assert_eq!(full, partial_analysis(FULL));
        let cut = first.find("我确认一下").unwrap();
        let p = partial_analysis(&first[..cut]);
        assert_eq!((p.replies.len(), p.intent.is_none(), p.risk.is_none()), (1, true, true));
        let cut = first.find("\"risk\"").unwrap();
        let p = partial_analysis(&first[..cut]);
        assert_eq!(p.replies.len(), 3);
        assert_eq!(p.intent, full.intent);
        assert!(p.risk.is_none());
    }

    #[test]
    fn a_pretty_printed_partial_analysis_is_read_too() {
        let v: Value = serde_json::from_str(FULL).unwrap();
        let pretty = serde_json::to_string_pretty(&v).unwrap();
        let cut = pretty.find("我确认一下").unwrap();
        let p = partial_analysis(&pretty[..cut]);
        assert_eq!(p.replies.len(), 1);
        assert_eq!(p.replies[0].text, "好的，周五前上线。");
        assert_eq!(p.risk.map(|r| r.reason), Some("对客户的承诺".to_string()));
        assert_eq!(partial_analysis(&pretty), partial_analysis(FULL));
    }
}
