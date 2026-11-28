//! Prompts for the reply assistant: analysis (intent, risk, 3-4 replies) and
//! rewrite (apply a spoken instruction to the chosen reply). Separate from the
//! agent / template prompts, which stay untouched.

use super::analysis::{KINDS, Kind, STANCES, Stance};
use super::conversation::{Conversation, Message};
use super::quality::Issue;
use crate::prompt::lang::Lang;
use crate::prompt::struct_prompt::ChatMessage;
use crate::redact::redact;
use crate::template::page_lang::spoken_lang;

/// Bump on every reply prompt change.
pub const REPLY_PROMPT_VERSION: &str = "r8";

const ANALYZE_ZH: &str = include_str!("../prompt/reply/analyze_zh.md");
const ANALYZE_EN: &str = include_str!("../prompt/reply/analyze_en.md");
const REWRITE_ZH: &str = include_str!("../prompt/reply/rewrite_zh.md");
const REWRITE_EN: &str = include_str!("../prompt/reply/rewrite_en.md");
const REPAIR_ZH: &str = include_str!("../prompt/reply/repair_zh.md");
const REPAIR_EN: &str = include_str!("../prompt/reply/repair_en.md");

/// When a message is of this kind (the `{{PLANS}}` lines of the analysis prompt).
fn kind_desc(k: Kind, lang: Lang) -> &'static str {
    match (k, lang) {
        (Kind::Ask, Lang::Zh) => "要你做事（包括直接布置任务、让你交东西）、给承诺、出席会议或接受某个期限",
        (Kind::Question, Lang::Zh) => "只问进度、情况或某个信息，不要你做新的事",
        (Kind::Vague, Lang::Zh) => "要你做事，但看不出具体是什么事或要做到什么程度（例如「那个东西」）",
        (Kind::Fyi, Lang::Zh) => "通知、表扬或感谢，不需要你做决定",
        (Kind::Criticism, Lang::Zh) => "批评、指出你的错误或追问原因",
        (Kind::Ask, Lang::En) => "asks you to do something (including a plain task or deliverable), commit, attend or accept a deadline",
        (Kind::Question, Lang::En) => "only asks for status, facts or an answer, no new work",
        (Kind::Vague, Lang::En) => "wants something but it is unclear what or how much",
        (Kind::Fyi, Lang::En) => "information, praise or thanks; no decision needed",
        (Kind::Criticism, Lang::En) => "criticism, a reported mistake, or \"what happened?\"",
    }
}

/// How to write a reply of this stance (analysis and repair prompts).
pub fn stance_rule(s: Stance, lang: Lang) -> &'static str {
    match (s, lang) {
        (Stance::Accept, Lang::Zh) => "直接答应：开头就说「好的」或「可以」，可以带上对方给出的时间；不加条件，不说「争取」「尽量」，不说要先确认，不反问。",
        (Stance::Conditional, Lang::Zh) => "有条件答应：答应，但用「前提是……」「只要……」说清楚一个前提（例如资源、范围或对方要先给的东西，用 [条件] 等占位符）；不要写成只是查日程。",
        (Stance::Defer, Lang::Zh) => "争取时间：不答应也不拒绝，说要先确认什么，并说在 [时间] 前回复。",
        (Stance::Pushback, Lang::Zh) => "礼貌推回：明确说做不到或有困难（原因用 [原因]，不要编具体事件），并给一个替代方案（换时间、缩小范围、换人或排优先级）。",
        (Stance::Answer, Lang::Zh) => "直接回答：直接给出对方要的信息；只有用户知道的内容用占位符（如 [进度]、[结论]）。",
        (Stance::Clarify, Lang::Zh) => "问清楚：只问一个对方消息里没说、但用户做事需要知道的具体问题（用问句）；不要把对方的问题问回去。",
        (Stance::Own, Lang::Zh) => "认下并处理：承认问题，不编原因，说马上怎么补救。",
        (Stance::Acknowledge, Lang::Zh) => "确认收到：简短确认或致谢，不额外承诺。",
        (Stance::Next, Lang::Zh) => "说下一步：确认后说用户接下来会做的一件具体的事（具体内容用占位符）。",
        (Stance::Accept, Lang::En) => "start with a plain yes (\"Sure\", \"Yes\"), may repeat a time the message gave; no condition, no \"I'll try\", no checking first, no question back.",
        (Stance::Conditional, Lang::En) => "say yes but state one condition with \"if\", \"as long as\" or \"provided\" (resources, scope, or something the other side must give first; a placeholder such as [condition]); not just checking a calendar.",
        (Stance::Defer, Lang::En) => "neither yes nor no yet; say what you need to check and that you will reply by [time].",
        (Stance::Pushback, Lang::En) => "say clearly that it does not work or is hard (reason as [reason], never an invented event), and offer an alternative (other time, smaller scope, someone else, a priority call).",
        (Stance::Answer, Lang::En) => "give the asked information directly; anything only the user knows is a placeholder such as [status] or [answer].",
        (Stance::Clarify, Lang::En) => "ask exactly one concrete question (a real question) the message left open that the user needs answered; never ask their own question back.",
        (Stance::Own, Lang::En) => "own the problem without inventing a cause, and say how it gets fixed now.",
        (Stance::Acknowledge, Lang::En) => "a short acknowledgement or thanks, no extra commitment.",
        (Stance::Next, Lang::En) => "acknowledge and name one concrete next step the user will take (details as placeholders).",
    }
}

/// Short stance name in the prompt lists.
fn stance_name(s: Stance, lang: Lang) -> &'static str {
    match (s, lang) {
        (Stance::Accept, Lang::Zh) => "直接答应",
        (Stance::Conditional, Lang::Zh) => "有条件答应",
        (Stance::Defer, Lang::Zh) => "争取时间",
        (Stance::Pushback, Lang::Zh) => "礼貌推回",
        (Stance::Answer, Lang::Zh) => "直接回答",
        (Stance::Clarify, Lang::Zh) => "问清楚",
        (Stance::Own, Lang::Zh) => "认下并处理",
        (Stance::Acknowledge, Lang::Zh) => "确认收到",
        (Stance::Next, Lang::Zh) => "说下一步",
        (Stance::Accept, Lang::En) => "agree",
        (Stance::Conditional, Lang::En) => "agree with a condition",
        (Stance::Defer, Lang::En) => "buy time",
        (Stance::Pushback, Lang::En) => "push back",
        (Stance::Answer, Lang::En) => "answer",
        (Stance::Clarify, Lang::En) => "clarify",
        (Stance::Own, Lang::En) => "own it",
        (Stance::Acknowledge, Lang::En) => "acknowledge",
        (Stance::Next, Lang::En) => "next step",
    }
}

/// What was wrong with a reply, for the repair call.
pub fn problem_text(i: &Issue, lang: Lang) -> String {
    match (i, lang) {
        (Issue::Echo, Lang::Zh) => "它把对方的问题问了回去，或者问了只有用户自己知道的事。".into(),
        (Issue::Restates, Lang::Zh) => "它只是复述了对方的消息，没有回应。".into(),
        (Issue::TooSimilar(_), Lang::Zh) => "它和其他选项太像了。".into(),
        (Issue::Unfounded(p), Lang::Zh) => format!("它替用户判断了把握（「{p}」）。"),
        (Issue::Invented(v), Lang::Zh) => format!("它写了对话里没有的时间或数字（「{v}」），要改用占位符。"),
        (Issue::BadPlaceholder(p), Lang::Zh) => format!("占位符 {p} 里写了例子或句子，只能写 [时间] 这样的短词。"),
        (Issue::WrongLang, Lang::Zh) => "它没有用中文写。".into(),
        (Issue::OffStance, Lang::Zh) => "它没有按这个立场来写，请严格按 <stance> 的写法。".into(),
        (Issue::Echo, Lang::En) => "It asks the other person their own question back, or asks something only the user knows.".into(),
        (Issue::Restates, Lang::En) => "It only restates the message instead of answering it.".into(),
        (Issue::TooSimilar(_), Lang::En) => "It is too close to another option.".into(),
        (Issue::Unfounded(p), Lang::En) => format!("It judges confidence for the user (\"{p}\")."),
        (Issue::Invented(v), Lang::En) => format!("It states a time or number that is not in the conversation (\"{v}\"); use a placeholder."),
        (Issue::BadPlaceholder(p), Lang::En) => format!("The placeholder {p} holds an example or a sentence; use a short word such as [time]."),
        (Issue::WrongLang, Lang::En) => "It is not written in English.".into(),
        (Issue::OffStance, Lang::En) => "It does not do what its stance says; follow <stance> strictly.".into(),
    }
}

/// Local models: the replies carry no `analysis`, and the JSON is one short
/// line (pretty-printing alone costs a third of the tokens).
fn lean(sys: String, lang: Lang) -> String {
    let rule = match lang {
        Lang::Zh => "- 先写 kind 和 replies，再写 intent 和 risk；intent 和 risk.reason 都写短句，不超过 20 个字。\n- JSON 写在一行里，不换行，不缩进。\n\n只输出 JSON：",
        Lang::En => "- Write kind and replies first, then intent and risk; keep intent and risk.reason short, at most 12 words each.\n- Write the JSON on one line, no line breaks or indentation.\n\nOutput only JSON: ",
    };
    let (head, tail) = match lang {
        Lang::Zh => sys.rsplit_once("\n\n只输出 JSON：").unwrap_or((&sys, "")),
        Lang::En => sys.rsplit_once("\n\nOutput only JSON: ").unwrap_or((&sys, "")),
    };
    let vague_note = match lang {
        Lang::Zh => "  （对方要你做事、但看不出具体是什么时，ask 的最后一个立场换成 clarify。）",
        Lang::En => "  (When the message wants something but it is unclear what, the last ask slot is clarify instead.)",
    };
    let mut head: Vec<&str> = head.lines().filter(|l| !l.trim_start().starts_with("- analysis")).collect();
    if let Some(i) = head.iter().position(|l| l.trim_start().starts_with("- ask: ")) {
        head.insert(i + 1, vague_note);
    }
    // Replies first (the grammar has this order too), so the first one shows early.
    let example = r#"{"kind": "...", "replies": [{"stance": "...", "text": "...", "reason": "..."}], "intent": "...", "risk": {"level": "low|medium|high", "reason": "..."}}"#;
    debug_assert!(tail.starts_with("{\"intent\""), "{tail}");
    format!("{}\n{rule}{example}", head.join("\n"))
}

/// The analysis system prompt with the kind plans and stance rules filled in.
fn analysis_system(lang: Lang, vague: bool) -> String {
    let (tpl, sep) = match lang {
        Lang::Zh => (ANALYZE_ZH, "（"),
        Lang::En => (ANALYZE_EN, " ("),
    };
    let close = if lang == Lang::Zh { "）" } else { ")" };
    let plans: Vec<String> = KINDS
        .iter()
        .map(|k| {
            let plan: Vec<&str> = k.plan_for(vague).iter().map(|s| s.as_str()).collect();
            format!("  - {}: {}{sep}{}{close}", k.as_str(), plan.join(" → "), kind_desc(*k, lang))
        })
        .collect();
    let colon = if lang == Lang::Zh { "：" } else { ": " };
    let stances: Vec<String> = STANCES
        .iter()
        .map(|s| {
            let rule = stance_rule(*s, lang);
            // The zh rules start with the stance name ("直接答应：…").
            let body = rule.split_once('：').map_or(rule, |(_, r)| r);
            format!("- {}{sep}{}{close}{colon}{body}", s.as_str(), stance_name(*s, lang))
        })
        .collect();
    tpl.trim_end().replace("{{PLANS}}", &plans.join("\n")).replace("{{STANCES}}", &stances.join("\n"))
}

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
    let vague = super::quality::is_vague(&conv.target_text());
    // Local: the system prompt does not depend on the message (not even on
    // `vague`: the grammar pins the clarify slot), so the server reuses its
    // cached prefix for every analysis.
    let sys = if cloud { analysis_system(lang, vague) } else { lean(analysis_system(lang, false), lang) };
    vec![msg("system", sys), msg("user", user)]
}

/// Repair call: rewrite one failing option for its stance, given the other
/// options and what was wrong with it.
pub fn build_repair_messages(
    conv: &Conversation,
    lang: Lang,
    cloud: bool,
    stance: Option<Stance>,
    others: &[&str],
    previous: &str,
    issues: &[Issue],
) -> Vec<ChatMessage> {
    let sys = match lang {
        Lang::Zh => REPAIR_ZH,
        Lang::En => REPAIR_EN,
    };
    let stance = match stance {
        Some(s) => format!("{}: {}", s.as_str(), stance_rule(s, lang)),
        None => "-".into(),
    };
    let others: Vec<String> = others.iter().enumerate().map(|(i, o)| format!("{}. {}", i + 1, guard(o, cloud))).collect();
    let problems: Vec<String> = issues.iter().map(|i| problem_text(i, lang)).collect();
    let user = format!(
        "<message>{}</message>\n<stance>{stance}</stance>\n<others>\n{}\n</others>\n<previous>{}</previous>\n<problem>{}</problem>",
        guard(&conv.target_text(), cloud),
        others.join("\n"),
        guard(previous, cloud),
        problems.join(" ")
    );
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
    fn the_local_analysis_prompt_is_lean_and_the_cloud_one_is_not() {
        for lang in [Lang::Zh, Lang::En] {
            let local = &build_analysis_messages(&conv("周五前能上线吗"), lang, false)[0].content;
            let cloud = &build_analysis_messages(&conv("周五前能上线吗"), lang, true)[0].content;
            assert!(cloud.contains("- analysis") && cloud.contains("\"analysis\""), "{lang:?}");
            assert!(!local.contains("analysis"), "{lang:?}\n{local}");
            assert!(local.contains("{\"kind\": \"...\", \"replies\": [{\"stance\": \"...\", \"text\": \"...\", \"reason\": \"...\"}], \"intent\""), "{local}");
            assert!(local.contains("JSON 写在一行里") || local.contains("JSON on one line"), "{local}");
            // Everything else of the prompt is kept.
            assert!(local.contains("{{") == cloud.contains("{{"));
            assert!(local.lines().count() + 1 >= cloud.lines().count(), "{lang:?}");
            assert!(local.trim_end().ends_with('}'), "{local}");
        }
        // The message is not part of the system prompt (cached prefix), not even
        // whether it is vague.
        let a = &build_analysis_messages(&conv("周五前能上线吗"), Lang::Zh, false)[0].content;
        let b = &build_analysis_messages(&conv("明天的会能来吗"), Lang::Zh, false)[0].content;
        let v = &build_analysis_messages(&conv("那个东西你再弄一下吧，尽快"), Lang::Zh, false)[0].content;
        assert_eq!(a, b);
        assert_eq!(a, v);
        assert!(a.contains("ask 的最后一个立场换成 clarify"), "{a}");
        let en = &build_analysis_messages(&conv("x"), Lang::En, false)[0].content;
        assert!(en.contains("the last ask slot is clarify instead"), "{en}");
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
    fn analysis_prompt_lists_every_kind_plan_and_stance() {
        use crate::reply::analysis::{KINDS, STANCES};
        for lang in [Lang::Zh, Lang::En] {
            let sys = &build_analysis_messages(&conv("周五前能上线吗"), lang, false)[0].content;
            assert!(!sys.contains("{{"), "{sys}");
            for k in KINDS {
                let plan: Vec<&str> = k.plan().iter().map(|s| s.as_str()).collect();
                let line = format!("{}: {}", k.as_str(), plan.join(" → "));
                assert!(sys.contains(&line), "{lang:?} misses {line}\n{sys}");
            }
            for s in STANCES {
                assert!(sys.contains(&format!("- {}（", s.as_str())) || sys.contains(&format!("- {} (", s.as_str())), "{lang:?} {s:?}");
            }
        }
    }

    #[test]
    fn repair_prompt_has_message_stance_others_previous_and_problem() {
        use crate::reply::analysis::Stance;
        use crate::reply::quality::Issue;
        let c = conv("周五前能上线吗 password=hunter2secret99");
        let m = build_repair_messages(&c, Lang::Zh, false, Some(Stance::Defer), &["能。", "能，但要[条件]。"], "周五能上线吗？", &[Issue::Echo]);
        assert_eq!(m.len(), 2);
        assert!(m[0].content.contains("\"text\""), "{}", m[0].content);
        let u = &m[1].content;
        let at = |t: &str| u.find(t).unwrap_or_else(|| panic!("{t} missing in {u}"));
        assert!(at("<message>") < at("<stance>") && at("<stance>") < at("<others>") && at("<others>") < at("<previous>") && at("<previous>") < at("<problem>"));
        assert!(u.contains(stance_rule(Stance::Defer, Lang::Zh)), "{u}");
        assert!(u.contains("1. 能。\n2. 能，但要[条件]。"), "{u}");
        assert!(u.contains("<previous>周五能上线吗？</previous>"), "{u}");
        assert!(u.contains(&problem_text(&Issue::Echo, Lang::Zh)), "{u}");
        assert!(u.contains("hunter2secret99"));
        let cloud = build_repair_messages(&c, Lang::En, true, None, &[], "x", &[Issue::Invented("5".into()), Issue::WrongLang]);
        assert!(!cloud[1].content.contains("hunter2secret99"));
        assert!(cloud[1].content.contains(&problem_text(&Issue::WrongLang, Lang::En)), "{}", cloud[1].content);
        assert!(cloud[1].content.contains("5"), "{}", cloud[1].content);
        assert_ne!(cloud[0].content, m[0].content);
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
