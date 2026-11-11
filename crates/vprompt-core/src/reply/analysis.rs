//! Analysis result `{intent, risk:{level,reason}, replies:[{text,reason,analysis}]}`:
//! JSON schemas, parsing and validation, and the privacy-safe log line.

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Risk {
    pub level: RiskLevel,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyOption {
    pub text: String,
    pub reason: String,
    pub analysis: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub intent: String,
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

/// Analysis output schema. Every object has all properties required and
/// `additionalProperties: false` (valid for OpenAI strict structured outputs).
/// `bounded` adds `minItems`/`maxItems` on `replies` (llama-server grammar).
pub fn analysis_schema(bounded: bool) -> Value {
    let strings = |fields: &[&str]| {
        let mut props = serde_json::Map::new();
        for f in fields {
            props.insert((*f).to_string(), json!({"type": "string"}));
        }
        props
    };
    let mut replies = json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": strings(&["text", "reason", "analysis"]),
            "required": ["text", "reason", "analysis"],
            "additionalProperties": false,
        },
    });
    if bounded {
        replies["minItems"] = json!(MIN_REPLIES);
        replies["maxItems"] = json!(MAX_REPLIES);
    }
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
            "replies": replies,
        },
        "required": ["intent", "risk", "replies"],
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
        replies.push(ReplyOption { text, reason: str_field(it, "reason"), analysis: str_field(it, "analysis") });
    }
    if replies.len() < MIN_REPLIES {
        return Err(format!("analysis: {} usable replies (need {MIN_REPLIES})", replies.len()));
    }
    replies.truncate(MAX_REPLIES);
    Ok(Analysis { intent, risk, replies })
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
    fn schema_is_strict_compatible_and_bounded_for_local() {
        let s = analysis_schema(false);
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(s["required"], json!(["intent", "risk", "replies"]));
        assert_eq!(s["properties"]["risk"]["additionalProperties"], json!(false));
        assert_eq!(s["properties"]["risk"]["required"], json!(["level", "reason"]));
        assert_eq!(s["properties"]["risk"]["properties"]["level"]["enum"], json!(RISK_LEVELS));
        let item = &s["properties"]["replies"]["items"];
        assert_eq!(item["additionalProperties"], json!(false));
        assert_eq!(item["required"], json!(["text", "reason", "analysis"]));
        assert!(s["properties"]["replies"].get("minItems").is_none());
        let b = analysis_schema(true);
        assert_eq!(b["properties"]["replies"]["minItems"], json!(MIN_REPLIES));
        assert_eq!(b["properties"]["replies"]["maxItems"], json!(MAX_REPLIES));
        let r = rewrite_schema();
        assert_eq!(r["required"], json!(["text"]));
        assert_eq!(r["additionalProperties"], json!(false));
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
