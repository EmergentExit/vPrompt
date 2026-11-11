//! Quality eval of the reply assistant on the fixed eval set
//! (`tests/reply_eval/cases.json`, 20 realistic manager / colleague messages).
//!
//! Usage: reply_eval [--llm-url http://127.0.0.1:18081] [--cases <json>] [--out <json>] [--md <markdown>] [--only id,id] [--label r5] [--pause secs] [--rescore <saved json>] [--no-repair]
//! Expects a llama-server already running at --llm-url with the app's LLM args
//! (local only). Runs the real `analyze` and the automatic checks of
//! `reply::quality`; the markdown has every output for reading by hand.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::{Value, json};
use vprompt_core::client::Result as CResult;
use vprompt_core::client::chat_stream::{ChatStream, LlamaChat};
use vprompt_core::prompt::lang::Lang;
use vprompt_core::prompt::struct_prompt::ChatMessage;
use vprompt_core::reply::conversation::{Conversation, Message};
use vprompt_core::reply::prompt::{REPLY_PROMPT_VERSION, reply_lang};
use vprompt_core::reply::analysis::Stance;
use vprompt_core::reply::quality::check_options;
use vprompt_core::reply::run::{ANALYZE_DEADLINE, analyze, analyze_once};

/// Counts model calls (the repair pass makes extra ones).
struct Counting {
    inner: LlamaChat,
    calls: AtomicUsize,
    /// Output characters streamed back (latency depends on it).
    chars: std::sync::Arc<AtomicUsize>,
}

#[async_trait]
impl ChatStream for Counting {
    async fn stream(&self, m: &[ChatMessage], s: &Value, n: usize) -> CResult<BoxStream<'static, CResult<String>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let chars = self.chars.clone();
        let st = self.inner.stream(m, s, n).await?;
        Ok(st
            .inspect(move |c| {
                if let Ok(c) = c {
                    chars.fetch_add(c.chars().count(), Ordering::SeqCst);
                }
            })
            .boxed())
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

fn conv(c: &Value) -> Conversation {
    let author = s(&c["author"]);
    let time = c["time"].as_str().map(str::to_string);
    Conversation {
        context: c["context"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                let own = m["own"].as_bool().unwrap_or(false);
                Message { author: (!own).then(|| s(&m["author"])).filter(|a| !a.is_empty()), time: None, text: s(&m["text"]), own }
            })
            .collect(),
        target: c["target"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| Message { author: Some(author.clone()), time: time.clone(), text: s(t), own: false })
            .collect(),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cases_path = arg(&args, "--cases")
        .unwrap_or_else(|| format!("{}/tests/reply_eval/cases.json", env!("CARGO_MANIFEST_DIR")));
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&cases_path).expect("read cases")).expect("cases json");
    let llm = Counting {
        inner: LlamaChat::new(arg(&args, "--llm-url").unwrap_or_else(|| "http://127.0.0.1:18081".into())),
        calls: AtomicUsize::new(0),
        chars: Default::default(),
    };
    // Pause between cases so a laptop GPU does not throttle under sustained load
    // (a user presses the hotkey now and then, not 20 times in a row).
    let pause = arg(&args, "--pause").and_then(|p| p.parse::<f64>().ok()).unwrap_or(0.0);
    let label = arg(&args, "--label").unwrap_or_else(|| REPLY_PROMPT_VERSION.to_string());
    let only = arg(&args, "--only").unwrap_or_default();
    // --no-repair: the first-pass analysis only (no quality pass).
    let no_repair = args.iter().any(|a| a == "--no-repair");
    let mut rows: Vec<Value> = Vec::new();
    // --rescore <json>: re-run only the automatic checks on saved outputs (no model).
    if let Some(p) = arg(&args, "--rescore") {
        let old: Value = serde_json::from_str(&std::fs::read_to_string(p).expect("read rescore")).expect("rescore json");
        for mut row in old["rows"].as_array().cloned().unwrap_or_default() {
            let Some(c) = cases.iter().find(|c| c["id"] == row["case"]) else { continue };
            let cv = conv(c);
            let lang = reply_lang(&cv, Lang::Zh);
            let message = cv.target_text();
            let source =
                cv.context.iter().map(|m| m.text.as_str()).chain([message.as_str()]).collect::<Vec<_>>().join("\n");
            if let Some(replies) = row["replies"].as_array_mut() {
                let texts: Vec<String> = replies.iter().map(|r| s(&r["text"])).collect();
                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                let stances: Vec<Option<Stance>> = replies.iter().map(|r| r["stance"].as_str().and_then(Stance::parse)).collect();
                for (r, i) in replies.iter_mut().zip(check_options(&refs, &stances, &message, &source, lang)) {
                    r["issues"] = json!(i.iter().map(|x| format!("{x:?}")).collect::<Vec<_>>());
                    r["checks"] = json!(i.iter().map(|x| x.name()).collect::<Vec<_>>());
                }
            }
            rows.push(row);
        }
    }
    for c in cases.iter().filter(|_| arg(&args, "--rescore").is_none()) {
        let id = s(&c["id"]);
        if !only.is_empty() && !only.split(',').any(|o| o == id) {
            continue;
        }
        let cv = conv(c);
        let lang = reply_lang(&cv, Lang::Zh);
        let message = cv.target_text();
        let source = cv.context.iter().map(|m| m.text.as_str()).chain([message.as_str()]).collect::<Vec<_>>().join("\n");
        if pause > 0.0 && !rows.is_empty() {
            tokio::time::sleep(std::time::Duration::from_secs_f64(pause)).await;
        }
        let before = llm.calls.load(Ordering::SeqCst);
        let chars_before = llm.chars.load(Ordering::SeqCst);
        let t0 = Instant::now();
        let a = if no_repair {
            let deadline = tokio::time::Instant::now() + ANALYZE_DEADLINE;
            analyze_once(&cv, lang, false, &llm, deadline).await
        } else {
            analyze(&cv, lang, false, &llm).await
        };
        let secs = t0.elapsed().as_secs_f64();
        let calls = llm.calls.load(Ordering::SeqCst) - before;
        let out_chars = llm.chars.load(Ordering::SeqCst) - chars_before;
        let mut row = json!({"case": id, "situation": c["situation"], "lang": format!("{lang:?}"), "message": message,
            "expect_risk": c["risk"], "secs": secs, "calls": calls, "out_chars": out_chars});
        match a {
            Ok(a) => {
                let texts: Vec<&str> = a.replies.iter().map(|r| r.text.as_str()).collect();
                let stances: Vec<Option<Stance>> = a.replies.iter().map(|r| r.stance).collect();
                let issues = check_options(&texts, &stances, &message, &source, lang);
                row["intent"] = json!(a.intent);
                row["kind"] = json!(a.kind.map(|k| k.as_str()));
                row["risk"] = json!({"level": a.risk.level.as_str(), "reason": a.risk.reason});
                row["risk_ok"] = json!(c["risk"].as_array().is_some_and(|l| l.iter().any(|x| x == a.risk.level.as_str())));
                row["replies"] = json!(
                    a.replies
                        .iter()
                        .zip(&issues)
                        .map(|(r, i)| json!({
                            "stance": r.stance.map(|x| x.as_str()),
                            "text": r.text, "reason": r.reason, "analysis": r.analysis,
                            "issues": i.iter().map(|x| format!("{x:?}")).collect::<Vec<_>>(),
                            "checks": i.iter().map(|x| x.name()).collect::<Vec<_>>(),
                        }))
                        .collect::<Vec<_>>()
                );
            }
            Err(e) => row["error"] = json!(e),
        }
        eprintln!("{id} done ({secs:.1}s, {calls} calls)");
        rows.push(row);
    }
    let summary = summary(&rows);
    eprintln!("{}", serde_json::to_string_pretty(&summary).unwrap());
    let out = json!({"label": label, "summary": summary, "rows": rows});
    if let Some(p) = arg(&args, "--md") {
        std::fs::write(p, markdown(&label, &summary, &rows)).expect("write md");
    }
    if let Some(p) = arg(&args, "--out") {
        std::fs::write(p, serde_json::to_string_pretty(&out).unwrap()).expect("write out");
    }
}

const CHECKS: [&str; 8] = ["echo", "restates", "similar", "unfounded", "invented", "placeholder", "lang", "stance"];

fn summary(rows: &[Value]) -> Value {
    let ok: Vec<&Value> = rows.iter().filter(|r| r.get("error").is_none()).collect();
    let replies: Vec<&Value> = ok.iter().flat_map(|r| r["replies"].as_array().into_iter().flatten()).collect();
    let count_ok = ok.iter().filter(|r| (3..=4).contains(&r["replies"].as_array().map_or(0, Vec::len))).count();
    let mut per = serde_json::Map::new();
    for c in CHECKS {
        let n = replies.iter().filter(|r| r["checks"].as_array().is_some_and(|v| v.iter().any(|x| x == c))).count();
        let cases = ok
            .iter()
            .filter(|r| r["replies"].as_array().into_iter().flatten().any(|x| x["checks"].as_array().is_some_and(|v| v.iter().any(|y| y == c))))
            .count();
        per.insert(c.into(), json!({"replies": n, "cases": cases}));
    }
    let clean = replies.iter().filter(|r| r["checks"].as_array().is_none_or(Vec::is_empty)).count();
    let clean_cases = ok
        .iter()
        .filter(|r| r["replies"].as_array().into_iter().flatten().all(|x| x["checks"].as_array().is_none_or(Vec::is_empty)))
        .count();
    let mut secs: Vec<f64> = rows.iter().filter_map(|r| r["secs"].as_f64()).collect();
    secs.sort_by(f64::total_cmp);
    let pct = |p: f64| if secs.is_empty() { 0.0 } else { secs[((secs.len() - 1) as f64 * p).round() as usize] };
    let levels: serde_json::Map<String, Value> =
        ["low", "medium", "high"].iter().map(|l| (l.to_string(), json!(ok.iter().filter(|r| r["risk"]["level"] == *l).count()))).collect();
    json!({
        "cases": rows.len(),
        "schema_ok": ok.len(),
        "count_ok": count_ok,
        "replies": replies.len(),
        "clean_replies": clean,
        "clean_cases": clean_cases,
        "risk_ok": ok.iter().filter(|r| r["risk_ok"] == json!(true)).count(),
        "risk_levels": levels,
        "checks": per,
        "calls": rows.iter().filter_map(|r| r["calls"].as_u64()).sum::<u64>(),
        "out_chars": rows.iter().filter_map(|r| r["out_chars"].as_u64()).sum::<u64>(),
        "secs_p50": pct(0.5),
        "secs_p90": pct(0.9),
        "secs_max": secs.last().copied().unwrap_or(0.0),
    })
}

fn esc(x: &str) -> String {
    x.replace('|', r"\|").replace('\n', " ")
}

fn markdown(label: &str, sum: &Value, rows: &[Value]) -> String {
    let mut out = format!("# reply eval {label}\n\n```json\n{}\n```\n\n", serde_json::to_string_pretty(sum).unwrap());
    for r in rows {
        out.push_str(&format!(
            "### {} ({}; {}, {:.1}s, {} calls, {} output chars)\n\nMessage: {}\n\n",
            s(&r["case"]),
            s(&r["situation"]),
            s(&r["lang"]),
            r["secs"].as_f64().unwrap_or(0.0),
            r["calls"],
            r["out_chars"],
            esc(&s(&r["message"]))
        ));
        if let Some(e) = r["error"].as_str() {
            out.push_str(&format!("**Error:** {e}\n\n"));
            continue;
        }
        out.push_str(&format!(
            "- kind: {}\n- intent: {}\n- risk: **{}** (expected {}): {}\n\n",
            r["kind"].as_str().unwrap_or("-"),
            s(&r["intent"]),
            s(&r["risk"]["level"]),
            r["expect_risk"],
            s(&r["risk"]["reason"])
        ));
        out.push_str("| # | stance | text | reason | analysis | issues |\n|---|---|---|---|---|---|\n");
        for (i, x) in r["replies"].as_array().into_iter().flatten().enumerate() {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                i + 1,
                x["stance"].as_str().unwrap_or("-"),
                esc(&s(&x["text"])),
                esc(&s(&x["reason"])),
                esc(&s(&x["analysis"])),
                x["issues"].as_array().map(|v| v.iter().map(s).collect::<Vec<_>>().join(", ")).unwrap_or_default()
            ));
        }
        out.push('\n');
    }
    out
}
