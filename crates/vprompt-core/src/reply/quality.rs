//! Automatic quality checks for reply options: echoes of the message, near
//! duplicates, unfounded judgements, invented dates / times / numbers, broken
//! placeholders and the wrong language. Used by the repair pass at runtime and
//! by the eval tool (`examples/reply_eval.rs`).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use super::analysis::Stance;
use crate::prompt::lang::Lang;
use crate::template::page_lang::spoken_lang;

/// A problem with one reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    /// A question that mostly repeats the message (asks the sender their own question back).
    Echo,
    /// The reply mostly restates the message.
    Restates,
    /// Too close to the earlier reply with this index.
    TooSimilar(usize),
    /// Judges feasibility or confidence for the user ("大概率可以", "should be fine").
    Unfounded(String),
    /// A date, time or number that is neither in the conversation nor a placeholder.
    Invented(String),
    /// A placeholder with an example or a sentence inside.
    BadPlaceholder(String),
    /// Written in the other language.
    WrongLang,
    /// Does not do what its stance says (an "agree" that hedges, a "buy time" that declines, ...).
    OffStance,
}

impl Issue {
    /// Short stable name (eval tables, logs; never contains message text).
    pub fn name(&self) -> &'static str {
        match self {
            Issue::Echo => "echo",
            Issue::Restates => "restates",
            Issue::TooSimilar(_) => "similar",
            Issue::Unfounded(_) => "unfounded",
            Issue::Invented(_) => "invented",
            Issue::BadPlaceholder(_) => "placeholder",
            Issue::WrongLang => "lang",
            Issue::OffStance => "stance",
        }
    }
}

/// Pairwise similarity (Dice on token bigrams) at or above this is "too similar".
pub const SIMILAR_AT: f64 = 0.5;
/// A question sentence whose bigrams are at least this much inside the message is an echo.
pub const ECHO_AT: f64 = 0.5;
/// A reply whose bigrams are at least this much inside the message restates it.
pub const RESTATE_AT: f64 = 0.7;

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}')
}

/// Lowercased tokens: one per CJK character, one per Latin word or number
/// (an apostrophe stays inside a word).
fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            out.push(c.to_string());
        } else if c.is_alphanumeric() || (c == '\'' || c == '’') && !word.is_empty() {
            word.push(if c == '’' { '\'' } else { c });
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn bigrams(s: &str) -> HashSet<(String, String)> {
    let t = tokens(s);
    if t.len() == 1 {
        return HashSet::from([(t[0].clone(), String::new())]);
    }
    t.windows(2).map(|w| (w[0].clone(), w[1].clone())).collect()
}

/// Dice coefficient of the token bigrams of `a` and `b` (0..=1).
pub fn similarity(a: &str, b: &str) -> f64 {
    let (x, y) = (bigrams(a), bigrams(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    2.0 * x.intersection(&y).count() as f64 / (x.len() + y.len()) as f64
}

/// Share of the token bigrams of `a` that also occur in `b` (0..=1).
pub fn containment(a: &str, b: &str) -> f64 {
    let x = bigrams(a);
    if x.is_empty() {
        return 0.0;
    }
    let y = bigrams(b);
    x.iter().filter(|g| y.contains(*g)).count() as f64 / x.len() as f64
}

/// Phrases that judge feasibility or confidence for the user (prompt rule since r5).
const UNFOUNDED: &[&str] = &[
    "大概率", "应该没问题", "应该可以", "应该能", "基本能", "基本可以", "基本没问题", "问题不大", "有把握", "有机会",
    "肯定能", "most likely", "should be fine", "should be doable", "should be no problem", "should be ok", "probably",
    "definitely can", "no doubt",
];

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]|【[^】]*】").unwrap());
static ZH_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[零一二三四五六七八九十两半]+(?:个小时|小时|分钟|点|号|日|天|周|个月|月)|(?:周|星期|礼拜)[一二三四五六日天末]|今天|今晚|明天|明早|明晚|后天|下周|本周|这周|月底|月初|下班前|上午|下午|中午|晚上|早上",
    )
    .unwrap()
});
static EN_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:today|tonight|tomorrow|monday|tuesday|wednesday|thursday|friday|saturday|sunday|january|february|march|april|june|july|august|september|october|november|december|eod|eow|end of (?:the )?(?:day|week|month)|this (?:morning|afternoon|evening|week)|next week|noon|midnight|weekend|(?:next|an|the|within the|within an) hour)\b",
    )
    .unwrap()
});
/// A question that hands the user's own question back to the sender: when *I*
/// can deliver, whether the sender's own time works, or a placeholder the user
/// should have filled ("您看 [具体细节] 吗").
static ASKS_BACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)我.*(?:什么时候|多久|几点|哪天)|这个时间点?(?:可以|行|合适)|\]\s*[吗呢]|\[[^\]]*(?:进度|预估|状态|progress|status|estimate)[^\]]*\]|\bwhen (?:can|could|should|will) i\b|\bdoes that time work\b",
    )
    .unwrap()
});
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());

/// Same wording for the same value: 明早 = 明天早上, "end of the month" = "end of month".
fn values_norm(s: &str) -> String {
    let mut t = s.to_lowercase();
    for (a, b) in [
        ("明早", "明天早上"),
        ("明晚", "明天晚上"),
        ("今早", "今天早上"),
        ("今晚", "今天晚上"),
        ("end of the ", "end of "),
        ("month-end", "end of month"),
        ("week-end", "end of week"),
    ] {
        t = t.replace(a, b);
    }
    t
}

/// Sentences that are questions, split into their clauses.
fn question_clauses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let end = matches!(c, '。' | '！' | '？' | '!' | '?' | '；' | ';' | '\n')
            || c == '.' && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if !end {
            cur.push(c);
            continue;
        }
        let s = std::mem::take(&mut cur);
        let t = s.trim();
        if c == '?' || c == '？' || t.ends_with(['吗', '呢', '么']) {
            out.extend(t.split(['，', ',', '、']).map(str::to_string));
        }
    }
    let t = cur.trim();
    if t.ends_with(['吗', '呢', '么']) {
        out.extend(t.split(['，', ',', '、']).map(str::to_string));
    }
    out
}

/// Checks one reply against the message (`message`), everything the user can
/// see (`source`: context + message) and the reply language.
pub fn reply_issues(text: &str, message: &str, source: &str, lang: Lang) -> Vec<Issue> {
    let mut out = Vec::new();
    let msg_norm = values_norm(message);
    let echo = question_clauses(text).iter().any(|q| {
        bigrams(q).len() >= 2 && containment(&values_norm(q), &msg_norm) >= ECHO_AT || ASKS_BACK.is_match(q)
    });
    if echo {
        out.push(Issue::Echo);
    } else if bigrams(text).len() >= 4 && containment(text, message) >= RESTATE_AT {
        out.push(Issue::Restates);
    }
    let lower = text.to_lowercase();
    if let Some(p) = UNFOUNDED.iter().find(|p| lower.contains(*p)) {
        out.push(Issue::Unfounded((*p).to_string()));
    }
    for m in PLACEHOLDER.find_iter(text) {
        let inner = m.as_str().trim_matches(['[', ']', '【', '】']);
        let cjk = inner.chars().filter(|c| is_cjk(*c)).count();
        let long = cjk > 8 || inner.split_whitespace().count() > 3;
        let example = ["例如", "比如", "e.g.", "such as", "：", ":", "，", ","].iter().any(|k| inner.to_lowercase().contains(k));
        if long || example {
            out.push(Issue::BadPlaceholder(m.as_str().to_string()));
        }
    }
    let bare = values_norm(&PLACEHOLDER.replace_all(text, " "));
    let src = values_norm(source);
    let src_digits: HashSet<&str> = DIGITS.find_iter(&src).map(|m| m.as_str()).collect();
    let mut invented: Vec<String> = Vec::new();
    for m in DIGITS.find_iter(&bare) {
        if !src_digits.contains(m.as_str()) {
            invented.push(m.as_str().to_string());
        }
    }
    for m in ZH_VALUE.find_iter(&bare).chain(EN_VALUE.find_iter(&bare)) {
        let v = m.as_str().to_lowercase();
        if v != "一点" && v != "半天" && !src.contains(&v) {
            invented.push(v);
        }
    }
    for v in invented {
        if !out.contains(&Issue::Invented(v.clone())) {
            out.push(Issue::Invented(v));
        }
    }
    if spoken_lang(&bare).is_some_and(|l| l != lang) {
        out.push(Issue::WrongLang);
    }
    out
}

static ACCEPT_OFF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)争取|尽量|前提|如果|需要先|先确认|确认一下|看一下|可能|\b(?:if|provided|depending|need to check|let me check|try to|might|not available|conflict|get back to you)\b").unwrap()
});
static CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)前提|如果|只要|条件|才能|的话|不过|但是|但|\b(?:if|provided|as long as|depending|once|but|assuming|on condition)\b").unwrap()
});
static DECLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)无法|不能|没法|没空|来不及|排不开|不行|\b(?:not available|can't|cannot|unable|won't be able|conflict)\b").unwrap()
});
static LATER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\[|确认|回复|回你|反馈|答复|核对|看一下|\b(?:confirm|get back|check|let you know|review|by)\b").unwrap()
});
static PUSHBACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)无法|不能|没法|来不及|排不开|紧|困难|冲突|推迟|延后|延到|晚一点|换|优先|替代|分工|调整|拆|先.+再|只能|抱歉|\b(?:can't|cannot|unable|conflict|tight|not able|instead|alternative|prioriti|push|move|delay|later|aggressive|won't|rather|first)").unwrap()
});

fn asks(text: &str) -> bool {
    text.contains(['?', '？']) || !question_clauses(text).is_empty()
}

/// True when `text` does not do what `stance` says (keyword rules; stances
/// without a rule never fail).
pub fn off_stance(text: &str, stance: Stance) -> bool {
    let bare = PLACEHOLDER.replace_all(text, "[]");
    match stance {
        Stance::Accept => ACCEPT_OFF.is_match(&bare),
        Stance::Conditional => !CONDITION.is_match(&bare),
        Stance::Defer => DECLINE.is_match(&bare) || !LATER.is_match(text),
        Stance::Pushback => !PUSHBACK.is_match(&bare),
        Stance::Clarify => !asks(text),
        Stance::Acknowledge => asks(text),
        Stance::Answer | Stance::Own | Stance::Next => false,
    }
}

/// `check_texts` plus the stance check for replies with a known stance.
pub fn check_options(texts: &[&str], stances: &[Option<Stance>], message: &str, source: &str, lang: Lang) -> Vec<Vec<Issue>> {
    let mut out = check_texts(texts, message, source, lang);
    for (i, v) in out.iter_mut().enumerate() {
        if stances.get(i).copied().flatten().is_some_and(|s| off_stance(texts[i], s)) {
            v.push(Issue::OffStance);
        }
    }
    out
}

/// Issues per reply, including near duplicates of an earlier reply.
pub fn check_texts(texts: &[&str], message: &str, source: &str, lang: Lang) -> Vec<Vec<Issue>> {
    texts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mut v = reply_issues(t, message, source, lang);
            if let Some(j) = (0..i).find(|&j| similarity(t, texts[j]) >= SIMILAR_AT) {
                v.push(Issue::TooSimilar(j));
            }
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSG_ZH: &str = "这个需求周五前能上线吗？客户在催";
    const MSG_EN: &str = "Can you join the 3pm call with the client?";

    fn names(v: &[Issue]) -> Vec<&'static str> {
        v.iter().map(Issue::name).collect()
    }

    #[test]
    fn similarity_is_high_for_near_duplicates_and_low_otherwise() {
        let a = "收到，我会在周三前把PPT发给您。汇报的细节我先梳理一下。";
        let b = "收到，我会在周三前把PPT发给您，汇报的细节我先梳理一下吧。";
        assert!(similarity(a, b) >= SIMILAR_AT, "{}", similarity(a, b));
        let c = "我这周排满了，能不能换个人讲？";
        assert!(similarity(a, c) < 0.2, "{}", similarity(a, c));
        let e1 = "Sure, I'll join the call at 3pm.";
        let e2 = "Sure, I will join the call at 3pm!";
        assert!(similarity(e1, e2) >= SIMILAR_AT, "{}", similarity(e1, e2));
        assert!(similarity(e1, "Could you send the agenda first?") < 0.2);
        assert_eq!(similarity("", "x"), 0.0);
    }

    #[test]
    fn containment_measures_how_much_of_a_is_in_b() {
        assert!(containment("周五能上线吗", MSG_ZH) >= 0.7, "{}", containment("周五能上线吗", MSG_ZH));
        assert!(containment("我[时间]前给你准话", MSG_ZH) < 0.2);
        assert_eq!(containment("", MSG_ZH), 0.0);
    }

    #[test]
    fn a_question_that_repeats_the_message_is_an_echo() {
        let r = "我这边正在跟开发确认一下，周五能上线吗？我尽快给你答复。";
        assert_eq!(names(&reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh)), vec!["echo"]);
        let r = "Can I join the 3pm call with the client?";
        assert!(names(&reply_issues(r, MSG_EN, MSG_EN, Lang::En)).contains(&"echo"));
        // A question about something the message did not say is fine.
        let r = "Who else will be on the call?";
        assert!(reply_issues(r, MSG_EN, MSG_EN, Lang::En).is_empty());
        let r = "具体是哪几个功能要在周五上线？";
        assert!(reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh).is_empty(), "{:?}", reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh));
    }

    #[test]
    fn a_restatement_is_flagged_but_a_real_answer_is_not() {
        let m = "明天下午的周会取消了，大家知悉一下";
        assert!(names(&reply_issues("明天下午的周会取消了，知悉。", m, m, Lang::Zh)).contains(&"restates"));
        assert!(reply_issues("收到，谢谢通知。", m, m, Lang::Zh).is_empty());
        assert!(reply_issues("Yes, I can join the call with the client.", MSG_EN, MSG_EN, Lang::En).is_empty());
    }

    #[test]
    fn unfounded_judgements_are_flagged() {
        let r = "我这边在推进，周五上线大概率可以。";
        assert_eq!(reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh), vec![Issue::Unfounded("大概率".into())]);
        let r = "That should be doable, I'll be there.";
        assert!(names(&reply_issues(r, MSG_EN, MSG_EN, Lang::En)).contains(&"unfounded"));
        // Plain agreement is fine.
        assert!(reply_issues("没问题，周五前上线。", MSG_ZH, MSG_ZH, Lang::Zh).is_empty());
    }

    #[test]
    fn values_not_in_the_conversation_must_be_placeholders() {
        let r = "我今天下午三点前给你准话。";
        let got = reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh);
        assert!(got.contains(&Issue::Invented("今天".into())), "{got:?}");
        assert!(got.contains(&Issue::Invented("三点".into())), "{got:?}");
        assert!(reply_issues("我[时间]前给你准话，周五的事我先确认。", MSG_ZH, MSG_ZH, Lang::Zh).is_empty());
        let got = reply_issues("I'll send an update by 5pm tomorrow.", MSG_EN, MSG_EN, Lang::En);
        assert!(got.contains(&Issue::Invented("5".into())), "{got:?}");
        assert!(got.contains(&Issue::Invented("tomorrow".into())), "{got:?}");
        // Values from the message or the context are fine.
        assert!(reply_issues("Sure, I'll be on the 3 PM call.", MSG_EN, MSG_EN, Lang::En).is_empty());
        let src = "登录改版明天要演示\n这个需求周五前能上线吗？";
        assert!(reply_issues("明天演示前我[时间]回你。", MSG_ZH, src, Lang::Zh).is_empty());
        // "一点" / "一下" are not times.
        assert!(reply_issues("我再看一下，稍等一点时间。", MSG_ZH, MSG_ZH, Lang::Zh).is_empty());
    }

    #[test]
    fn a_question_that_hands_the_users_own_question_back_is_an_echo() {
        let m = "睡了吗？明早九点前把数据再跑一遍发我";
        for r in [
            "我正在处理，大概 [进度] 什么时候能给您？",
            "我明天早上九点前可以发给您，您看这个时间可以吗？",
            "我需要确认一下具体需要哪个部分，您看 [具体细节] 吗？",
            // The sender's own deadline asked back, in other words (明早 = 明天早上).
            "我需要确认一下数据范围，明天早上九点前可以吗？",
        ] {
            assert!(names(&reply_issues(r, m, m, Lang::Zh)).contains(&"echo"), "{r}");
        }
        assert!(names(&reply_issues("When can I get it to you?", MSG_EN, MSG_EN, Lang::En)).contains(&"echo"));
        // Asking for something the sender knows is fine.
        assert!(reply_issues("好的，需要用哪个版本的数据？", m, m, Lang::Zh).is_empty());
        assert!(reply_issues("I have a conflict then, could we do [time] instead?", MSG_EN, MSG_EN, Lang::En).is_empty());
    }

    #[test]
    fn paraphrased_values_from_the_message_are_not_invented() {
        let m = "睡了吗？明早九点前把数据再跑一遍发我";
        assert!(reply_issues("好的，我明天早上九点前把数据跑完发给您。", m, m, Lang::Zh).is_empty());
        let m = "Leadership wants it wrapped by end of month. Can you commit to that?";
        assert!(reply_issues("I can commit to the end of the month.", m, m, Lang::En).is_empty());
        assert!(reply_issues("Month-end works if [condition].", m, m, Lang::En).is_empty());
        let got = reply_issues("I'll send a full report in the next hour.", m, m, Lang::En);
        assert!(names(&got).contains(&"invented"), "{got:?}");
    }

    #[test]
    fn placeholders_with_examples_are_flagged() {
        let r = "我[具体时间，例如：今天下午]前回复你。";
        assert!(names(&reply_issues(r, MSG_ZH, MSG_ZH, Lang::Zh)).contains(&"placeholder"));
        let r = "I'll confirm by [time, e.g. 5pm].";
        assert!(names(&reply_issues(r, MSG_EN, MSG_EN, Lang::En)).contains(&"placeholder"));
        assert!(reply_issues("I'll confirm by [time].", MSG_EN, MSG_EN, Lang::En).is_empty());
        assert!(reply_issues("Could we do [alternative time]?", MSG_EN, MSG_EN, Lang::En).is_empty());
        assert!(reply_issues("我和[相关部门/同事]确认一下。", MSG_ZH, MSG_ZH, Lang::Zh).is_empty());
        let r = "I'll confirm by [the time you are free next week].";
        assert!(names(&reply_issues(r, MSG_EN, MSG_EN, Lang::En)).contains(&"placeholder"));
    }

    #[test]
    fn the_wrong_language_is_flagged() {
        assert_eq!(reply_issues("Sure, I'll check.", MSG_ZH, MSG_ZH, Lang::Zh), vec![Issue::WrongLang]);
        assert!(reply_issues("好的，PPT 我来改。", MSG_ZH, MSG_ZH, Lang::Zh).is_empty());
    }

    #[test]
    fn a_reply_that_does_not_do_what_its_stance_says_is_off_stance() {
        use crate::reply::analysis::Stance::*;
        let off = |t: &str, st| off_stance(t, st);
        // Accept means yes, without hedging or checking first.
        assert!(off("我争取周五前上线，需要确认一下接口联调的最终情况。", Accept));
        assert!(off("I can look into it. I'll get back to you with an estimate.", Accept));
        assert!(!off("可以，周五前上线。", Accept));
        assert!(!off("Yes, I can join the 3pm call with the client.", Accept));
        // A condition must be stated.
        assert!(off("好的，我会在 [时间] 前完成。", Conditional));
        assert!(!off("可以，前提是[条件]能先定下来。", Conditional));
        assert!(!off("I can commit to that, provided [condition].", Conditional));
        // Buying time is not declining.
        assert!(off("I am not available at 3pm. Can we look at an alternative time?", Defer));
        assert!(!off("我先确认一下[进度]，[时间]前回你。", Defer));
        // Pushing back needs a refusal or an alternative.
        assert!(off("我需要 [原因] 来确保下次不会再犯。我会在 [时间] 前给你一个完整的复盘。", Pushback));
        assert!(!off("周五有点紧，因为[原因]，先上核心功能可以吗？", Pushback));
        assert!(!off("I have a conflict then. Could we do [time] instead?", Pushback));
        assert!(!off("我这边需要一些时间整理数据，能否将截止日期延到 [新日期]？", Pushback));
        // Clarify asks; acknowledge does not.
        assert!(off("好的，我去看看。", Clarify));
        assert!(!off("具体是哪几个功能？", Clarify));
        assert!(off("收到，后续有什么要我跟进的吗？", Acknowledge));
        assert!(!off("收到，谢谢。", Acknowledge));
        // Stances without a rule never fail.
        assert!(!off("好的。", Answer) && !off("好的。", Own) && !off("好的。", Next));
    }

    #[test]
    fn check_options_adds_the_stance_check() {
        use crate::reply::analysis::Stance;
        let texts = ["可以，周五前上线。", "好的，我会在 [时间] 前完成。", "我先确认一下[进度]，[时间]前回你。"];
        let stances = [Some(Stance::Accept), Some(Stance::Conditional), None];
        let got = check_options(&texts, &stances, MSG_ZH, MSG_ZH, Lang::Zh);
        assert!(got[0].is_empty() && got[2].is_empty(), "{got:?}");
        assert_eq!(got[1], vec![Issue::OffStance]);
        assert_eq!(Issue::OffStance.name(), "stance");
    }

    #[test]
    fn near_duplicate_replies_are_flagged_on_the_later_one() {
        let texts = ["好的，我[时间]前给你准话。", "我先确认一下进度，[时间]前回你。", "好的，我[时间]前给你准话！"];
        let got = check_texts(&texts, MSG_ZH, MSG_ZH, Lang::Zh);
        assert!(got[0].is_empty() && got[1].is_empty(), "{got:?}");
        assert_eq!(got[2], vec![Issue::TooSimilar(0)]);
    }
}
