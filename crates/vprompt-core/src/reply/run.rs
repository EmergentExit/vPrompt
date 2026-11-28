//! The two model calls of the reply assistant.

use std::time::Duration;

use futures::StreamExt;
use tokio::time::Instant;

use super::analysis::{
    Analysis, MIN_REPLIES, PartialAnalysis, Stance, analysis_schema, option_schema, parse_analysis, parse_option, parse_rewrite,
    partial_analysis, rewrite_schema,
};
use super::conversation::Conversation;
use super::prompt::{build_analysis_messages, build_repair_messages, build_rewrite_messages};
use super::quality::{Issue, SIMILAR_AT, check_options, is_vague, similarity};
use crate::client::chat_stream::ChatStream;
use crate::pipeline::looping;
use crate::prompt::lang::Lang;
use crate::prompt::struct_prompt::ChatMessage;

/// Analysis (local models can be slow on the first call).
pub const ANALYZE_DEADLINE: Duration = Duration::from_secs(90);
pub const REWRITE_DEADLINE: Duration = Duration::from_secs(60);
/// One repair call (a single short option).
pub const REPAIR_DEADLINE: Duration = Duration::from_secs(20);
/// Repair calls per analysis at most (each regenerates one reply), so a bad
/// analysis cannot double the latency.
pub const MAX_REPAIRS: usize = 2;

/// One analysis call; one retry when the reply does not validate (e.g. only
/// two replies). `cloud` redacts secrets and uses the strict schema. Then the
/// quality pass: each failing reply is regenerated once for its slot.
pub async fn analyze(conv: &Conversation, lang: Lang, cloud: bool, llm: &dyn ChatStream) -> Result<Analysis, String> {
    analyze_streaming(conv, lang, cloud, llm, MAX_REPAIRS, &|_| {}).await
}

/// Repair calls the app allows: none on a local model, where each one costs
/// several seconds; a reply that fails the checks is dropped instead.
pub fn repairs_for(cloud: bool) -> usize {
    if cloud { MAX_REPAIRS } else { 0 }
}

/// `analyze` with at most `max_repairs` repair calls, reporting what the
/// analysis call has produced so far: `on_partial` gets the finished fields
/// and replies each time they change, so they can be shown while the rest is
/// still generated. The returned analysis is the final word (the quality pass
/// may drop or replace replies that were reported).
pub async fn analyze_streaming(
    conv: &Conversation,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
    max_repairs: usize,
    on_partial: &(dyn Fn(&PartialAnalysis) + Send + Sync),
) -> Result<Analysis, String> {
    let deadline = Instant::now() + ANALYZE_DEADLINE;
    let a = analyze_once_with(conv, lang, cloud, llm, deadline, on_partial).await?;
    Ok(repair(a, conv, lang, cloud, llm, deadline, max_repairs).await)
}

/// The analysis call (with its one retry) without the quality pass (the eval
/// tool uses it to measure the first-pass quality).
pub async fn analyze_once(
    conv: &Conversation,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
    deadline: Instant,
) -> Result<Analysis, String> {
    analyze_once_with(conv, lang, cloud, llm, deadline, &|_| {}).await
}

async fn analyze_once_with(
    conv: &Conversation,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
    deadline: Instant,
    on_partial: &(dyn Fn(&PartialAnalysis) + Send + Sync),
) -> Result<Analysis, String> {
    let last = std::sync::Mutex::new(PartialAnalysis::default());
    let on_raw = |raw: &str| {
        let p = partial_analysis(raw);
        let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
        if *l != p {
            *l = p.clone();
            drop(l);
            on_partial(&p);
        }
    };
    let msgs = build_analysis_messages(conv, lang, cloud);
    // OpenAI strict mode gets the flat schema; llama-server's grammar pins the stance slots.
    let schema = analysis_schema(!cloud, is_vague(&conv.target_text()));
    let chars = conv.target_text().chars().count() + conv.context.iter().map(|m| m.text.chars().count()).sum::<usize>();
    let mut last = String::new();
    for _ in 0..2 {
        let raw = collect(llm, &msgs, &schema, chars, deadline, &on_raw).await?;
        match parse_analysis(&raw) {
            Ok(a) => return Ok(a),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Issues of every reply of `a` (`message`/`source` as in `quality::reply_issues`).
fn issues_of(a: &Analysis, message: &str, source: &str, lang: Lang) -> Vec<Vec<Issue>> {
    let texts: Vec<&str> = a.replies.iter().map(|r| r.text.as_str()).collect();
    let stances: Vec<_> = a.replies.iter().map(|r| r.stance).collect();
    check_options(&texts, &stances, message, source, lang)
}

/// Pins every reply's stance to the plan of its kind (the cloud schema cannot):
/// with as many replies as slots, slot i gets plan[i]; otherwise a missing,
/// repeated or foreign stance gets the next unused one. Returns the replies
/// whose stance changed (their text was written for another stance).
fn pin_stances(a: &mut Analysis, vague: bool) -> Vec<bool> {
    let mut forced = vec![false; a.replies.len()];
    let Some(kind) = a.kind else { return forced };
    let plan = kind.plan_for(vague);
    if a.replies.len() == plan.len() {
        for (i, r) in a.replies.iter_mut().enumerate() {
            if r.stance != Some(plan[i]) {
                r.stance = Some(plan[i]);
                forced[i] = true;
            }
        }
        return forced;
    }
    let mut used: Vec<Stance> = Vec::new();
    let mut bad: Vec<usize> = Vec::new();
    for (i, r) in a.replies.iter().enumerate() {
        match r.stance {
            Some(s) if plan.contains(&s) && !used.contains(&s) => used.push(s),
            _ => bad.push(i),
        }
    }
    for i in bad {
        let next = plan.iter().copied().find(|s| !used.contains(s));
        if let Some(s) = next {
            used.push(s);
        }
        a.replies[i].stance = next;
        forced[i] = true;
    }
    forced
}

/// `issues_of` plus OffStance for replies whose stance was pinned.
fn issues_pinned(a: &Analysis, forced: &[bool], message: &str, source: &str, lang: Lang) -> Vec<Vec<Issue>> {
    let mut v = issues_of(a, message, source, lang);
    for (i, f) in forced.iter().enumerate() {
        if *f && !v[i].contains(&Issue::OffStance) {
            v[i].push(Issue::OffStance);
        }
    }
    v
}

/// The quality pass. A failing reply gets one short call that rewrites only its
/// slot (same stance), at most `MAX_REPAIRS` calls in all; the new version is
/// kept when it has fewer problems (counting a near duplicate of any other reply).
/// The worst reply is repaired first. Replies that still fail are dropped (worst
/// first; on a tie later slots go first, so slot 0 stays) while more than
/// `MIN_REPLIES` remain. A failed repair call never fails the analysis.
async fn repair(
    mut a: Analysis,
    conv: &Conversation,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
    deadline: Instant,
    max_repairs: usize,
) -> Analysis {
    let message = conv.target_text();
    let source =
        conv.context.iter().map(|m| m.text.as_str()).chain([message.as_str()]).collect::<Vec<_>>().join("\n");
    let mut forced = pin_stances(&mut a, is_vague(&message));
    let mut issues = issues_pinned(&a, &forced, &message, &source, lang);
    let mut order: Vec<usize> = (0..a.replies.len()).filter(|&i| !issues[i].is_empty()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(issues[i].len()), i));
    let mut calls = 0;
    for i in order {
        if issues[i].is_empty() || calls >= max_repairs {
            continue;
        }
        calls += 1;
        let others: Vec<&str> =
            a.replies.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, r)| r.text.as_str()).collect();
        let old = &a.replies[i];
        let msgs = build_repair_messages(conv, lang, cloud, old.stance, &others, &old.text, &issues[i]);
        let until = deadline.min(Instant::now() + REPAIR_DEADLINE);
        let Ok(raw) = collect(llm, &msgs, &option_schema(), old.text.chars().count() + message.chars().count(), until, &|_| {}).await
        else {
            continue;
        };
        let Ok(new) = parse_option(&raw, old.stance) else { continue };
        let mut cand = a.clone();
        cand.replies[i] = new;
        let mut cforced = forced.clone();
        cforced[i] = false;
        let ci = issues_pinned(&cand, &cforced, &message, &source, lang);
        // check_texts only flags the later reply of a pair; a repair must not copy a later one either.
        let dup_later = !ci[i].iter().any(|x| matches!(x, Issue::TooSimilar(_)))
            && (i + 1..cand.replies.len()).any(|j| similarity(&cand.replies[i].text, &cand.replies[j].text) >= SIMILAR_AT);
        if ci[i].len() + usize::from(dup_later) < issues[i].len() {
            a = cand;
            issues = ci;
            forced = cforced;
        }
    }
    // Drop what still fails, worst first, down to the minimum.
    let mut failing: Vec<usize> = (0..a.replies.len()).filter(|&i| !issues[i].is_empty()).collect();
    failing.sort_by_key(|&i| (std::cmp::Reverse(issues[i].len()), i == 0, std::cmp::Reverse(i)));
    let drop: Vec<usize> = failing.into_iter().take(a.replies.len().saturating_sub(MIN_REPLIES)).collect();
    let mut k = 0;
    a.replies.retain(|_| {
        k += 1;
        !drop.contains(&(k - 1))
    });
    a
}

/// Pre-reads the local analysis prompt so the first reply analysis finds its
/// system prompt cached on the server. Stops after the first token (dropping
/// the stream cancels the request); errors and hangs are ignored.
pub async fn warm_up_analysis(lang: Lang, llm: &dyn ChatStream) {
    let text = match lang {
        Lang::Zh => "你好",
        Lang::En => "Hi",
    };
    let Some(conv) = Conversation::from_selection(text) else { return };
    let msgs = build_analysis_messages(&conv, lang, false);
    let schema = analysis_schema(true, false);
    let deadline = Instant::now() + ANALYZE_DEADLINE;
    if let Ok(Ok(mut stream)) = tokio::time::timeout_at(deadline, llm.stream(&msgs, &schema, text.chars().count())).await {
        let _ = tokio::time::timeout_at(deadline, stream.next()).await;
    }
}

/// Rewrites `reply` by the spoken `instruction`.
pub async fn rewrite(
    message: &str,
    reply: &str,
    instruction: &str,
    lang: Lang,
    cloud: bool,
    llm: &dyn ChatStream,
) -> Result<String, String> {
    let msgs = build_rewrite_messages(message, reply, instruction, lang, cloud);
    let deadline = Instant::now() + REWRITE_DEADLINE;
    let raw = collect(llm, &msgs, &rewrite_schema(), reply.chars().count() + instruction.chars().count(), deadline, &|_| {}).await?;
    parse_rewrite(&raw)
}

/// The whole streamed reply, or an error (never containing message text).
async fn collect(
    llm: &dyn ChatStream,
    msgs: &[ChatMessage],
    schema: &serde_json::Value,
    chars: usize,
    deadline: Instant,
    on_raw: &(dyn Fn(&str) + Send + Sync),
) -> Result<String, String> {
    let mut stream = match tokio::time::timeout_at(deadline, llm.stream(msgs, schema, chars)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(format!("model: {e}")),
        Err(_) => return Err("model: timed out".into()),
    };
    let mut raw = String::new();
    loop {
        match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(Some(Ok(chunk))) => {
                raw.push_str(&chunk);
                if looping(&raw) {
                    return Err("model: output loops".into());
                }
                on_raw(&raw);
            }
            Ok(Some(Err(e))) => return Err(format!("model: {e}")),
            Ok(None) => return Ok(raw),
            Err(_) => return Err("model: timed out".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::Result as CResult;
    use crate::prompt::struct_prompt::ChatMessage;
    use crate::reply::analysis::{MIN_REPLIES, Stance};
    use async_trait::async_trait;
    use futures::stream::{BoxStream, StreamExt};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    /// Replies with the queued answers in order (the last one repeats); records requests.
    struct Script {
        answers: Vec<String>,
        seen: Mutex<Vec<(Vec<ChatMessage>, Value)>>,
    }
    impl Script {
        fn new(answers: Vec<String>) -> Self {
            Self { answers, seen: Mutex::new(vec![]) }
        }
        fn calls(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }
    #[async_trait]
    impl ChatStream for Script {
        async fn stream(&self, m: &[ChatMessage], s: &Value, _n: usize) -> CResult<BoxStream<'static, CResult<String>>> {
            let i = {
                let mut seen = self.seen.lock().unwrap();
                seen.push((m.to_vec(), s.clone()));
                seen.len() - 1
            };
            let a = self.answers[i.min(self.answers.len() - 1)].clone();
            let parts: Vec<CResult<String>> =
                a.chars().collect::<Vec<_>>().chunks(7).map(|c| Ok(c.iter().collect())).collect();
            Ok(futures::stream::iter(parts).boxed())
        }
    }

    fn answer(n: usize) -> String {
        let texts = ["好的，没问题。", "可以，但需要[条件]。", "我先确认，[时间]前回你。", "我手上排不开，换个人行吗"];
        let replies: Vec<Value> =
            (0..n).map(|i| json!({"text": texts[i % 4], "reason": "r", "analysis": "a"})).collect();
        json!({"intent": "催上线", "risk": {"level": "high", "reason": "承诺"}, "replies": replies}).to_string()
    }

    fn conv() -> Conversation {
        Conversation::from_selection("这个需求周五前能上线吗？客户在催 password=hunter2secret99").unwrap()
    }

    #[tokio::test]
    async fn analysis_is_parsed_with_the_right_schema() {
        let llm = Script::new(vec![answer(4)]);
        let a = analyze(&conv(), Lang::Zh, true, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 4);
        assert_eq!(llm.calls(), 1);
        let seen = llm.seen.lock().unwrap();
        // Cloud: strict schema without array bounds, and redacted input.
        assert!(seen[0].1["properties"]["replies"].get("minItems").is_none());
        let sent: String = seen[0].0.iter().map(|m| m.content.as_str()).collect();
        assert!(!sent.contains("hunter2secret99"), "{sent}");
    }

    #[tokio::test]
    async fn local_gets_bounded_schema_and_unredacted_input() {
        let llm = Script::new(vec![answer(3)]);
        analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        let seen = llm.seen.lock().unwrap();
        assert_eq!(seen[0].1, analysis_schema(true, false), "llama-server gets the stance-slot grammar");
        assert!(seen[0].0[1].content.contains("hunter2secret99"));
    }

    #[tokio::test]
    async fn an_invalid_reply_is_retried_once() {
        let llm = Script::new(vec![answer(2), answer(3)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 3);
        assert_eq!(llm.calls(), 2);

        let llm = Script::new(vec![answer(2)]);
        let e = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap_err();
        assert!(e.contains("replies"), "{e}");
        assert_eq!(llm.calls(), 2, "only one retry");
    }

    /// An `ask` analysis with these reply texts (stances from the plan).
    fn ask(texts: &[&str]) -> String {
        let plan = crate::reply::analysis::Kind::Ask.plan();
        let replies: Vec<Value> = texts
            .iter()
            .zip(plan)
            .map(|(t, s)| json!({"stance": s.as_str(), "text": t, "reason": "好处", "analysis": "效果"}))
            .collect();
        json!({"intent": "催上线", "kind": "ask", "risk": {"level": "high", "reason": "承诺"}, "replies": replies}).to_string()
    }

    /// An analysis of `kind` with these (stance, text) replies.
    fn with_stances(kind: &str, replies: &[(&str, &str)]) -> String {
        let replies: Vec<Value> = replies
            .iter()
            .map(|(s, t)| json!({"stance": s, "text": t, "reason": "好处", "analysis": "效果"}))
            .collect();
        json!({"intent": "催上线", "kind": kind, "risk": {"level": "high", "reason": "承诺"}, "replies": replies}).to_string()
    }

    fn previous(seen: &[(Vec<ChatMessage>, Value)], i: usize) -> String {
        let u = &seen[i].0[1].content;
        let a = u.find("<previous>").unwrap() + "<previous>".len();
        u[a..u.find("</previous>").unwrap()].to_string()
    }

    fn option(text: &str) -> String {
        json!({"text": text, "reason": "新好处", "analysis": "新效果"}).to_string()
    }

    const GOOD: [&str; 4] = [
        "可以，周五前上线。",
        "可以，前提是[条件]能先定下来。",
        "我先跟开发确认[进度]，[时间]前回你。",
        "周五有点紧，因为[原因]，先上核心功能可以吗？",
    ];
    const ECHO: &str = "我在确认，周五前能上线吗？";

    #[tokio::test]
    async fn a_clean_analysis_makes_no_extra_call() {
        let llm = Script::new(vec![ask(&GOOD)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(llm.calls(), 1);
        assert_eq!(a.replies.len(), 4);
        assert_eq!(a.kind, Some(crate::reply::analysis::Kind::Ask));
        assert_eq!(a.replies[2].stance, Some(Stance::Defer));
    }

    #[tokio::test]
    async fn a_failing_reply_is_repaired_with_one_short_call_for_its_slot() {
        let fixed = "我先确认一下影响范围，[时间]前给你准话。";
        let llm = Script::new(vec![ask(&[GOOD[0], GOOD[1], ECHO, GOOD[3]]), option(fixed)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(llm.calls(), 2);
        assert_eq!(a.replies.len(), 4);
        assert_eq!(a.replies[2].text, fixed);
        assert_eq!(a.replies[2].stance, Some(Stance::Defer), "the slot keeps its stance");
        assert_eq!(a.replies[2].reason, "新好处");
        let seen = llm.seen.lock().unwrap();
        assert_eq!(seen[1].1, option_schema());
        let u = &seen[1].0[1].content;
        assert!(u.contains("<previous>我在确认，周五前能上线吗？</previous>"), "{u}");
        assert!(u.contains("<stance>defer"), "{u}");
        assert!(u.contains(GOOD[0]) && u.contains(GOOD[3]), "{u}");
    }

    #[tokio::test]
    async fn a_reply_that_still_fails_is_dropped_when_three_remain() {
        let llm = Script::new(vec![ask(&[GOOD[0], GOOD[1], ECHO, GOOD[3]]), option("周五前能上线吗？")]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(llm.calls(), 2, "one repair at most per reply");
        let texts: Vec<&str> = a.replies.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec![GOOD[0], GOOD[1], GOOD[3]]);
    }

    #[tokio::test]
    async fn with_three_replies_the_better_version_is_kept() {
        let three = |t: &str| with_stances("question", &[("answer", GOOD[0]), ("defer", t), ("clarify", "具体是哪几个功能要上线？")]);
        // Echo + invented value; the repair only invents a value: fewer problems, kept.
        let better = "我[时间]前回你，今天先确认。";
        let llm = Script::new(vec![three("我今天确认，周五前能上线吗？"), option(better)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 3);
        assert_eq!(a.replies[1].text, better);
        // The repair is worse: the original stays.
        let llm = Script::new(vec![three(ECHO), option("Sure, I'll check today.")]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(a.replies.len(), 3);
        assert_eq!(a.replies[1].text, ECHO);
        // A broken repair answer also keeps the original.
        let llm = Script::new(vec![three(ECHO), "{not json".to_string()]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(a.replies[1].text, ECHO);
        assert_eq!(llm.calls(), 2);
    }

    #[tokio::test]
    async fn repairs_are_capped_so_latency_stays_bounded() {
        let bad = ["周五前能上线吗？", "客户在催吗？", "我今天确认，周五前能上线吗？", "周五前上线大概率可以。"];
        let llm = Script::new(vec![ask(&bad), option("还是周五前能上线吗？")]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(llm.calls(), 1 + MAX_REPAIRS);
        assert_eq!(a.replies.len(), MIN_REPLIES, "failing replies are dropped down to the minimum");
    }

    #[tokio::test]
    async fn cloud_stances_are_pinned_to_the_plan_and_a_wrong_slot_is_repaired() {
        // Strict cloud schema cannot pin stances: the model repeats "accept".
        let raw = with_stances(
            "ask",
            &[("accept", GOOD[0]), ("accept", "好的，没问题，我来安排。"), ("defer", GOOD[2]), ("pushback", GOOD[3])],
        );
        let fixed = "行，只要你先给我[条件]就可以。";
        let llm = Script::new(vec![raw, option(fixed)]);
        let a = analyze(&conv(), Lang::Zh, true, &llm).await.unwrap();
        let stances: Vec<_> = a.replies.iter().map(|r| r.stance).collect();
        assert_eq!(stances, vec![Some(Stance::Accept), Some(Stance::Conditional), Some(Stance::Defer), Some(Stance::Pushback)]);
        assert_eq!(llm.calls(), 2);
        assert_eq!(a.replies[1].text, fixed);
        let seen = llm.seen.lock().unwrap();
        assert!(seen[1].0[1].content.contains("<stance>conditional"), "{}", seen[1].0[1].content);
    }

    #[tokio::test]
    async fn on_a_tie_later_slots_are_dropped_first() {
        let first = "可以，周五前上线大概率没问题。";
        let last = "周五有点紧，换个时间大概率更好。";
        let llm = Script::new(vec![ask(&[first, GOOD[1], GOOD[2], last]), option("周五前能上线吗？")]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        let texts: Vec<&str> = a.replies.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec![first, GOOD[1], GOOD[2]], "slot 0 (the plain yes) stays");
    }

    #[tokio::test]
    async fn the_worst_reply_is_repaired_first() {
        let one = "可以，前提是[条件]，大概率没问题。";
        let one_too = "我先确认[进度]，大概率[时间]前回你。";
        let three = "周五前上线大概率可以，今天给你准话。";
        let llm = Script::new(vec![ask(&[GOOD[0], one, one_too, three]), option("我手上排不开，能不能换个人？")]);
        analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        let seen = llm.seen.lock().unwrap();
        assert_eq!(seen.len(), 1 + MAX_REPAIRS);
        assert_eq!(previous(&seen, 1), three);
        assert_eq!(previous(&seen, 2), one);
    }

    #[tokio::test]
    async fn a_repair_that_duplicates_another_reply_is_rejected() {
        let clarify = "具体是哪几个功能要上线？";
        let bad = "目前[进度]，大概率周五能上线。";
        let raw = with_stances("question", &[("answer", bad), ("defer", GOOD[2]), ("clarify", clarify)]);
        let llm = Script::new(vec![raw, option(clarify)]);
        let a = analyze(&conv(), Lang::Zh, false, &llm).await.unwrap();
        assert_eq!(llm.calls(), 2);
        assert_eq!(a.replies.len(), 3);
        assert_eq!(a.replies[0].text, bad, "the duplicate of a later reply is not taken");
    }

    #[tokio::test]
    async fn a_vague_request_gets_the_clarify_plan() {
        let c = Conversation::from_selection("那个东西你再弄一下吧，尽快").unwrap();
        let llm = Script::new(vec![ask(&GOOD)]);
        analyze(&c, Lang::Zh, false, &llm).await.unwrap();
        let seen = llm.seen.lock().unwrap();
        // Local: the grammar pins the clarify slot; the (cached) prompt says when.
        assert_eq!(seen[0].1, analysis_schema(true, true));
        assert!(seen[0].0[0].content.contains("ask 的最后一个立场换成 clarify"), "{}", seen[0].0[0].content);
    }

    #[tokio::test]
    async fn replies_are_reported_while_the_analysis_streams() {
        let llm = Script::new(vec![ask(&GOOD)]);
        let seen: std::sync::Mutex<Vec<PartialAnalysis>> = std::sync::Mutex::new(Vec::new());
        let a = analyze_streaming(&conv(), Lang::Zh, false, &llm, 0, &|p| seen.lock().unwrap().push(p.clone())).await.unwrap();
        let seen = seen.into_inner().unwrap();
        // Reported one step at a time: intent and risk first, then each reply.
        let counts: Vec<usize> = seen.iter().map(|p| p.replies.len()).collect();
        assert_eq!(counts.iter().copied().filter(|&n| n > 0).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        assert!(seen.iter().any(|p| p.intent.is_some() && p.replies.is_empty()), "intent before the first reply");
        assert!(seen.windows(2).all(|w| w[0] != w[1]), "only changes are reported");
        let last = seen.last().unwrap();
        assert_eq!(last.replies, a.replies);
        assert_eq!(last.intent.as_deref(), Some(a.intent.as_str()));
    }

    #[tokio::test]
    async fn local_analysis_makes_no_repair_call_and_drops_failing_replies() {
        assert_eq!(repairs_for(false), 0);
        assert_eq!(repairs_for(true), MAX_REPAIRS);
        let llm = Script::new(vec![ask(&[GOOD[0], GOOD[1], ECHO, GOOD[3]]), option("我先确认，[时间]前回你。")]);
        let a = analyze_streaming(&conv(), Lang::Zh, false, &llm, repairs_for(false), &|_| {}).await.unwrap();
        assert_eq!(llm.calls(), 1);
        let texts: Vec<&str> = a.replies.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, vec![GOOD[0], GOOD[1], GOOD[3]]);
    }

    #[tokio::test]
    async fn warm_up_sends_the_local_analysis_prompt_once() {
        let llm = Script::new(vec![ask(&GOOD)]);
        warm_up_analysis(Lang::Zh, &llm).await;
        let seen = llm.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1, analysis_schema(true, false));
        let real = build_analysis_messages(&conv(), Lang::Zh, false);
        assert_eq!(seen[0].0[0].content, real[0].content, "same system prompt as a real analysis");
    }

    #[tokio::test]
    async fn rewrite_returns_the_new_text() {
        let llm = Script::new(vec![json!({"text": "可以，我下午三点前回复你。"}).to_string()]);
        let t = rewrite("周五能上线吗", "可以。", "加上我下午三点前回复", Lang::Zh, true, &llm).await.unwrap();
        assert_eq!(t, "可以，我下午三点前回复你。");
        assert_eq!(llm.seen.lock().unwrap()[0].1["required"], json!(["text"]));
        let bad = Script::new(vec![json!({"text": ""}).to_string()]);
        assert!(rewrite("a", "b", "c", Lang::Zh, true, &bad).await.is_err());
    }
}
