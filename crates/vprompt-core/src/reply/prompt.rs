//! Prompts for the reply assistant: analysis (intent, risk, 3-4 replies) and
//! rewrite (apply a spoken instruction to the chosen reply). Separate from the
//! agent / template prompts, which stay untouched.

use super::conversation::{Conversation, Message};
use crate::prompt::lang::Lang;
use crate::prompt::struct_prompt::ChatMessage;
use crate::redact::redact;
use crate::template::page_lang::spoken_lang;

/// Bump on every reply prompt change.
pub const REPLY_PROMPT_VERSION: &str = "r2";

const ANALYZE_ZH: &str = include_str!("../prompt/reply/analyze_zh.md");
const ANALYZE_EN: &str = include_str!("../prompt/reply/analyze_en.md");
const REWRITE_ZH: &str = include_str!("../prompt/reply/rewrite_zh.md");
const REWRITE_EN: &str = include_str!("../prompt/reply/rewrite_en.md");

/// Language of the replies: the language the analysed message is written in,
/// else `fallback` (Settings).
pub fn reply_lang(conv: &Conversation, fallback: Lang) -> Lang {
    spoken_lang(&conv.target_text()).unwrap_or(fallback)
}

fn msg(role: &str, content: String) -> ChatMessage {
    ChatMessage { role: role.into(), content }
}

/// Redacts secrets when the text leaves the machine.
fn guard(s: &str, cloud: bool) -> String {
    if cloud { redact(s) } else { s.to_string() }
}

/// `[Alice 10:30] text` / `[我 10:31] text` for the context block.
fn line(m: &Message, lang: Lang, cloud: bool) -> String {
    let who = if m.own {
        match lang {
            Lang::Zh => "我".to_string(),
            Lang::En => "Me".to_string(),
        }
    } else {
        m.author.as_deref().map(|a| guard(a, cloud)).unwrap_or_else(|| match lang {
            Lang::Zh => "对方".to_string(),
            Lang::En => "Them".to_string(),
        })
    };
    let head = match &m.time {
        Some(t) => format!("{who} {t}"),
        None => who,
    };
    format!("[{head}] {}", guard(&m.text, cloud))
}

/// Analysis call. `cloud`: secrets in the conversation are redacted first.
pub fn build_analysis_messages(conv: &Conversation, lang: Lang, cloud: bool) -> Vec<ChatMessage> {
    let sys = match lang {
        Lang::Zh => ANALYZE_ZH,
        Lang::En => ANALYZE_EN,
    };
    let mut user = String::new();
    if !conv.context.is_empty() {
        let lines: Vec<String> = conv.context.iter().map(|m| line(m, lang, cloud)).collect();
        user.push_str(&format!("<context>\n{}\n</context>\n", lines.join("\n")));
    }
    let mut attrs = String::new();
    if let Some(a) = conv.target_author() {
        attrs.push_str(&format!(" from=\"{}\"", guard(a, cloud).replace('"', "'")));
    }
    if let Some(t) = conv.target_time() {
        attrs.push_str(&format!(" time=\"{}\"", t.replace('"', "'")));
    }
    user.push_str(&format!("<message{attrs}>{}</message>", guard(&conv.target_text(), cloud)));
    vec![msg("system", sys.trim_end().to_string()), msg("user", user)]
}

/// Rewrite call: the original message, the current reply and the spoken instruction.
pub fn build_rewrite_messages(
    message: &str,
    reply: &str,
    instruction: &str,
    lang: Lang,
    cloud: bool,
) -> Vec<ChatMessage> {
    let sys = match lang {
        Lang::Zh => REWRITE_ZH,
        Lang::En => REWRITE_EN,
    };
    let user = format!(
        "<message>{}</message>\n<reply>{}</reply>\n<instruction>{}</instruction>",
        guard(message.trim(), cloud),
        guard(reply.trim(), cloud),
        guard(instruction.trim(), cloud)
    );
    vec![msg("system", sys.trim_end().to_string()), msg("user", user)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply::conversation::{Conversation, Message};

    fn m(author: Option<&str>, text: &str, own: bool) -> Message {
        Message { author: author.map(str::to_string), time: Some("10:3x".into()), text: text.into(), own }
    }

    fn conv(target: &str) -> Conversation {
        Conversation {
            target: vec![m(Some("Alice"), target, false)],
            context: vec![m(Some("Alice"), "早", false), m(None, "早，在的", true)],
        }
    }

    #[test]
    fn reply_language_follows_the_message() {
        assert_eq!(reply_lang(&conv("这个需求周五前能上线吗？客户在催"), Lang::En), Lang::Zh);
        assert_eq!(reply_lang(&conv("Can you join the 3pm call with the client?"), Lang::Zh), Lang::En);
        assert_eq!(reply_lang(&conv("👍 ?!"), Lang::En), Lang::En);
        assert_eq!(reply_lang(&conv("👍 ?!"), Lang::Zh), Lang::Zh);
    }

    #[test]
    fn analysis_prompt_per_language_with_placeholders() {
        let zh = build_analysis_messages(&conv("周五前能上线吗"), Lang::Zh, false);
        assert_eq!(zh.len(), 2);
        assert_eq!(zh[0].role, "system");
        assert!(zh[0].content.contains("[时间]"), "{}", zh[0].content);
        assert!(zh[0].content.contains("\"replies\""));
        let en = build_analysis_messages(&conv("Can you join the call?"), Lang::En, false);
        assert!(en[0].content.contains("[time]"), "{}", en[0].content);
        assert_ne!(zh[0].content, en[0].content);
    }

    #[test]
    fn analysis_input_marks_context_me_and_the_target() {
        let c = conv("这个需求周五前能上线吗？\n客户在催");
        let u = &build_analysis_messages(&c, Lang::Zh, false)[1];
        assert_eq!(u.role, "user");
        let ctx = u.content.find("<context>").unwrap();
        let msg = u.content.find("<message").unwrap();
        assert!(ctx < msg);
        assert!(u.content.contains("[Alice 10:3x] 早"), "{}", u.content);
        assert!(u.content.contains("[我 10:3x] 早，在的"), "{}", u.content);
        assert!(u.content.contains("from=\"Alice\""), "{}", u.content);
        assert!(u.content.contains("这个需求周五前能上线吗？\n客户在催</message>"), "{}", u.content);
        let en = &build_analysis_messages(&c, Lang::En, false)[1];
        assert!(en.content.contains("[Me 10:3x]"), "{}", en.content);
        // A selection has no context and no author.
        let s = Conversation::from_selection("Can you join?").unwrap();
        let u = &build_analysis_messages(&s, Lang::En, false)[1];
        assert!(!u.content.contains("<context>"), "{}", u.content);
        assert!(u.content.contains("<message>Can you join?</message>"), "{}", u.content);
    }

    #[test]
    fn cloud_requests_are_redacted_local_ones_are_not() {
        let secret = "password=hunter2secret99";
        let mut c = conv(&format!("用这个登录：{secret}"));
        c.context[0].text = "token: ghp_abcdefghijklmnopqrstuvwxyz0123456789AB".into();
        let cloud = build_analysis_messages(&c, Lang::Zh, true);
        let all: String = cloud.iter().map(|m| m.content.as_str()).collect();
        assert!(!all.contains("hunter2secret99"), "{all}");
        assert!(!all.contains("ghp_abcdefghijklmnopqrstuvwxyz"), "{all}");
        assert!(all.contains("password=***"), "{all}");
        let local = build_analysis_messages(&c, Lang::Zh, false);
        assert!(local[1].content.contains("hunter2secret99"));

        let rw = build_rewrite_messages(&format!("登录 {secret}"), "好的 sk-abcdefghijklmnopqrstuvwxyz", "语气软一点", Lang::Zh, true);
        let all: String = rw.iter().map(|m| m.content.as_str()).collect();
        assert!(!all.contains("hunter2secret99") && !all.contains("sk-abcdefghij"), "{all}");
    }

    #[test]
    fn rewrite_prompt_has_message_reply_and_instruction() {
        let rw = build_rewrite_messages("周五能上线吗", "可以，周五前上线。", "加上我下午三点前回复", Lang::Zh, false);
        assert_eq!(rw.len(), 2);
        assert!(rw[0].content.contains("\"text\""), "{}", rw[0].content);
        let u = &rw[1].content;
        let (a, b, c) = (u.find("<message>").unwrap(), u.find("<reply>").unwrap(), u.find("<instruction>").unwrap());
        assert!(a < b && b < c, "{u}");
        assert!(u.contains("<instruction>加上我下午三点前回复</instruction>"), "{u}");
        let en = build_rewrite_messages("Can you join?", "Sure.", "softer", Lang::En, false);
        assert_ne!(en[0].content, rw[0].content);
    }
}
