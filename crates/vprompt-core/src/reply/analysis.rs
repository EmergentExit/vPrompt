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

fn reply_item(stance: Value) -> Value {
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

fn analysis_object(kind: Value, replies: Value) -> Value {
    json!({
        "type": "object",
        "properties": {
            "intent": {"type": "string"},
            "risk": {
                "type": "object",
                "properties": {
                    "level": {"type": "string", "enum": RISK_LEVELS},
                    "reason": {"type": "string"},
                },
                "required": ["level", "reason"],
                "additionalProperties": false,
            },
            "kind": kind,
            "replies": replies,
        },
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
///   model picks the kind and then fills the slots in order.
/// `vague`: the message is a vague request (`Kind::plan_for`).
pub fn analysis_schema(bounded: bool, vague: bool) -> Value {
    if !bounded {
        return analysis_object(
            json!({"type": "string", "enum": KINDS.map(Kind::as_str)}),
            json!({"type": "array", "items": reply_item(json!({"type": "string", "enum": STANCES.map(Stance::as_str)}))}),
        );
    }
    let alts: Vec<Value> = KINDS
        .iter()
        .map(|k| {
            let plan = k.plan_for(vague);
            let items: Vec<Value> =
                plan.iter().map(|s| reply_item(json!({"type": "string", "const": s.as_str()}))).collect();
            analysis_object(
                json!({"type": "string", "const": k.as_str()}),
                json!({"type": "array", "prefixItems": items, "minItems": plan.len(), "maxItems": plan.len()}),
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
            assert_eq!(alt["required"], json!(["intent", "risk", "kind", "replies"]));
            assert_eq!(alt["properties"]["kind"]["const"], json!(k.as_str()));
            let r = &alt["properties"]["replies"];
            let items = r["prefixItems"].as_array().unwrap();
            let stances: Vec<&str> = items.iter().map(|i| i["properties"]["stance"]["const"].as_str().unwrap()).collect();
            assert_eq!(stances, k.plan().iter().map(|s| s.as_str()).collect::<Vec<_>>());
            assert_eq!(r["minItems"], json!(k.plan().len()));
            assert_eq!(r["maxItems"], json!(k.plan().len()));
            assert_eq!(items[0]["required"], json!(["stance", "text", "reason", "analysis"]));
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
}
