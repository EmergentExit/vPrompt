//! Smoke test of the reply assistant prompts (analysis + rewrite) against real models.
//!
//! Usage: reply_smoke --mode cloud|local [--llm-url http://127.0.0.1:18081] [--out <json>] [--only id,id]
//! Cloud needs OPENAI_API_KEY in the environment (never printed). Local expects a
//! llama-server already running at --llm-url with the app's LLM args.

use std::time::Instant;

use serde_json::{Value, json};
use vprompt_core::client::chat_stream::{ChatStream, LlamaChat, OpenAiChat};
use vprompt_core::prompt::lang::Lang;
use vprompt_core::reply::conversation::{Conversation, Message};
use vprompt_core::reply::prompt::reply_lang;
use vprompt_core::reply::run::{analyze, rewrite};

// Same values as the app's cloud defaults (src-tauri/src/backend.rs).
const CLOUD_LLM_MODEL: &str = "gpt-6-luna";
const CLOUD_REASONING: &str = "none";

struct Case {
    id: &'static str,
    /// (author, text, own) oldest first; the last non-own block is the target.
    context: &'static [(&'static str, &'static str, bool)],
    target: &'static [&'static str],
    author: &'static str,
    /// Spoken instruction for the rewrite of reply #2.
    instruction: &'static str,
}

const CASES: &[Case] = &[
    Case {
        id: "zh-deadline",
        context: &[("王经理", "登录改版那个需求进度怎么样了？", false), ("", "在做了，接口联调中", true)],
        target: &["这个需求周五前能上线吗？客户在催"],
        author: "王经理",
        instruction: "语气再软一点，加上我今天下午三点前给准话",
    },
    Case {
        id: "en-call",
        context: &[],
        target: &["Can you join the 3pm call with the client?"],
        author: "Sarah Miller",
        instruction: "make it shorter and say I need the agenda first",
    },
    Case {
        id: "zh-present",
        context: &[("李总", "季度汇报定在下周二上午", false)],
        target: &["下周的季度汇报你来讲吧", "PPT 周三前发我看一下"],
        author: "李总",
        instruction: "改成我愿意讲，但是 PPT 要周四才能给",
    },
    Case {
        id: "en-numbers",
        context: &[("", "Sent the weekly report, let me know if anything looks off", true)],
        target: &[
            "Hey, the numbers in yesterday's report don't match the dashboard.",
            "Can you look into it before the leadership sync tomorrow morning?",
        ],
        author: "David Chen",
        instruction: "add that I'll send an update by 5pm today",
    },
];

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn conv(c: &Case) -> Conversation {
    let m = |a: &str, t: &str, own: bool| Message {
        author: (!own && !a.is_empty()).then(|| a.to_string()),
        time: None,
        text: t.to_string(),
        own,
    };
    Conversation {
        context: c.context.iter().map(|(a, t, o)| m(a, t, *o)).collect(),
        target: c.target.iter().map(|t| m(c.author, t, false)).collect(),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = arg(&args, "--mode").expect("--mode cloud|local required");
    let cloud = mode == "cloud";
    let llm: Box<dyn ChatStream> = if cloud {
        let key = std::env::var("OPENAI_API_KEY").expect("OPENAI_API_KEY not set");
        Box::new(OpenAiChat::new("https://api.openai.com", key, CLOUD_LLM_MODEL, CLOUD_REASONING))
    } else {
        Box::new(LlamaChat::new(arg(&args, "--llm-url").unwrap_or_else(|| "http://127.0.0.1:18081".into())))
    };
    let only = arg(&args, "--only").unwrap_or_default();
    let mut out: Vec<Value> = Vec::new();
    for c in CASES {
        if !only.is_empty() && !only.split(',').any(|o| o == c.id) {
            continue;
        }
        let cv = conv(c);
        let lang = reply_lang(&cv, Lang::Zh);
        let t0 = Instant::now();
        let a = analyze(&cv, lang, cloud, llm.as_ref()).await;
        let secs = t0.elapsed().as_secs_f64();
        let mut row = json!({"case": c.id, "mode": mode, "lang": format!("{lang:?}"), "message": cv.target_text(), "analysis_secs": secs});
        match a {
            Ok(a) => {
                row["intent"] = json!(a.intent);
                row["risk"] = json!({"level": a.risk.level.as_str(), "reason": a.risk.reason});
                row["replies"] =
                    json!(a.replies.iter().map(|r| json!({"text": r.text, "reason": r.reason, "analysis": r.analysis})).collect::<Vec<_>>());
                let pick = &a.replies[1.min(a.replies.len() - 1)].text;
                let t1 = Instant::now();
                let r = rewrite(&cv.target_text(), pick, c.instruction, lang, cloud, llm.as_ref()).await;
                row["rewrite"] = json!({
                    "from": pick,
                    "instruction": c.instruction,
                    "result": r.clone().unwrap_or_default(),
                    "error": r.err(),
                    "secs": t1.elapsed().as_secs_f64(),
                });
            }
            Err(e) => row["error"] = json!(e),
        }
        eprintln!("{} done ({secs:.1}s)", c.id);
        out.push(row);
    }
    let text = serde_json::to_string_pretty(&out).unwrap();
    if let Some(p) = arg(&args, "--out") {
        std::fs::write(p, &text).expect("write out");
    }
    println!("{text}");
}
