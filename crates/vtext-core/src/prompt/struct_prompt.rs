//! Structured-prompt messages (port of asr-bench prompts.py s4) plus the optional context block.

use super::lang::Lang;
use crate::PromptContext;

/// Bump on every prompt change (part of the cache key). d1 = s4 + context block;
/// d2 = plus the strict context rule for local models; d3 = refs only requested
/// when the transcript has a deictic cue; d4 = local false-start rule.
pub const PROMPT_VERSION: &str = "d4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    fn new(role: &str, content: String) -> Self {
        Self { role: role.into(), content }
    }
}

const HEAD: &str = include_str!("s4/head.md");
const CLEAN_RULES: &str = include_str!("s4/clean_rules.md");
const RULES_ZH: &str = include_str!("s4/rules_zh.md");
const RULES_EN: &str = include_str!("s4/rules_en.md");
const TAIL: &str = include_str!("s4/tail.md");
const CONTEXT_ZH: &str = include_str!("s4/context_zh.md");
const CONTEXT_EN: &str = include_str!("s4/context_en.md");
/// Same context rules without the refs instruction (no reference in the utterance).
const CONTEXT_NOREFS_ZH: &str = include_str!("s4/context_norefs_zh.md");
const CONTEXT_NOREFS_EN: &str = include_str!("s4/context_norefs_en.md");
/// Extra context rule for small local models, which copy context names into the task body.
const CONTEXT_LOCAL_ZH: &str = include_str!("s4/context_local_zh.md");
const CONTEXT_LOCAL_EN: &str = include_str!("s4/context_local_en.md");
/// Local-only clean rule: conservative false-start removal. Kept out of the
/// shared s4 base so the asr-bench prompt goldens stay byte-identical.
const LOCAL_CLEAN_ZH: &str = include_str!("s4/local_clean_zh.md");
const LOCAL_CLEAN_EN: &str = include_str!("s4/local_clean_en.md");

struct Example {
    src: &'static str,
    vocab: &'static [&'static str],
    clean: &'static str,
    zh: &'static str,
    en: &'static str,
    template: &'static str,
}

macro_rules! example {
    ($n:literal, $vocab:expr, $template:literal) => {
        Example {
            src: include_str!(concat!("s4/ex", $n, "_src.md")),
            vocab: $vocab,
            clean: include_str!(concat!("s4/ex", $n, "_clean.md")),
            zh: include_str!(concat!("s4/ex", $n, "_zh.md")),
            en: include_str!(concat!("s4/ex", $n, "_en.md")),
            template: $template,
        }
    };
}

const EXAMPLES: [Example; 4] = [
    example!("1", &["cartStore.ts", "CartItem.vue"], "bug"),
    example!("2", &["SettingsPage.vue", "localStorage"], "feature"),
    example!("3", &["config.rs", "GitHub"], "bug"),
    example!("4", &["fetchUser"], "none"),
];

fn system(lang: Lang) -> String {
    let rules = match lang {
        Lang::Zh => RULES_ZH,
        Lang::En => RULES_EN,
    };
    format!("{HEAD}\n\n{CLEAN_RULES}\n\n{rules}\n\n{TAIL}")
}

fn jstr(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

/// Same bytes as Python `json.dumps({...}, ensure_ascii=False)`.
fn answer(clean: &str, structured: &str, template: &str) -> String {
    format!(
        "{{\"clean\": {}, \"structured\": {}, \"template\": {}}}",
        jstr(clean),
        jstr(structured),
        jstr(template)
    )
}

/// Context block for the user message; empty fields are omitted, None when nothing is left.
fn context_block(ctx: &PromptContext) -> Option<String> {
    let parts: Vec<String> = [
        ("agent", &ctx.agent_recent),
        ("terminal", &ctx.terminal_tail),
        ("git", &ctx.git_summary),
    ]
    .iter()
    .filter(|(_, v)| !v.trim().is_empty())
    .map(|(tag, v)| format!("<{tag}>{v}</{tag}>\n"))
    .collect();
    (!parts.is_empty()).then(|| format!("<context>\n{}</context>\n", parts.concat()))
}

fn user(text: &str, vocab: &[String], context: Option<&str>) -> String {
    let head = if vocab.is_empty() { String::new() } else { format!("项目词汇（仅供参考）：{}\n", vocab.join(", ")) };
    format!("{head}{}<transcript>{text}</transcript>", context.unwrap_or(""))
}

pub fn build_struct_messages(
    text: &str,
    vocab: &[String],
    lang: Lang,
    ctx: Option<&PromptContext>,
) -> Vec<ChatMessage> {
    build_struct_messages_with(text, vocab, lang, ctx, false)
}

/// `build_struct_messages`, with `strict_context` adding one line to the context section (local
/// models): context names go into refs only. The s4 base prompt is the same either way.
pub fn build_struct_messages_with(
    text: &str,
    vocab: &[String],
    lang: Lang,
    ctx: Option<&PromptContext>,
    strict_context: bool,
) -> Vec<ChatMessage> {
    let block = ctx.and_then(context_block);
    let wants_refs = crate::refs::has_deictic_cue(text);
    let mut sys = system(lang);
    if block.is_some() {
        sys.push_str("\n\n");
        sys.push_str(match (lang, wants_refs) {
            (Lang::Zh, true) => CONTEXT_ZH,
            (Lang::En, true) => CONTEXT_EN,
            (Lang::Zh, false) => CONTEXT_NOREFS_ZH,
            (Lang::En, false) => CONTEXT_NOREFS_EN,
        });
        // The strict "context names go only into refs" rule makes no sense
        // when refs were not requested.
        if strict_context && wants_refs {
            sys.push('\n');
            sys.push_str(match lang {
                Lang::Zh => CONTEXT_LOCAL_ZH,
                Lang::En => CONTEXT_LOCAL_EN,
            });
        }
    }
    // Local models produce more false starts; the rule applies with or without
    // a context block and never touches the shared base goldens.
    if strict_context {
        sys.push_str("\n\n");
        sys.push_str(match lang {
            Lang::Zh => LOCAL_CLEAN_ZH,
            Lang::En => LOCAL_CLEAN_EN,
        });
    }
    let mut msgs = vec![ChatMessage::new("system", sys)];
    for ex in &EXAMPLES {
        let v: Vec<String> = ex.vocab.iter().map(|s| s.to_string()).collect();
        msgs.push(ChatMessage::new("user", user(ex.src, &v, None)));
        let structured = if lang == Lang::Zh { ex.zh } else { ex.en };
        msgs.push(ChatMessage::new("assistant", answer(ex.clean, structured, ex.template)));
    }
    msgs.push(ChatMessage::new("user", user(text, vocab, block.as_deref())));
    msgs
}
