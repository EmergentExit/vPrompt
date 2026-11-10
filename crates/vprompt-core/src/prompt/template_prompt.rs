//! Prompts for the non-agent templates (email, Piazza, Teams, LinkedIn, user
//! templates, plain). Separate from the s4 agent prompt, which stays
//! byte-identical; only the clean rules are shared.

use super::lang::Lang;
use super::struct_prompt::ChatMessage;

/// Bump on every template prompt change.
pub const TEMPLATE_PROMPT_VERSION: &str = "t1";

const HEAD: &str = include_str!("tpl/head.md");
const CLEAN_RULES: &str = include_str!("s4/clean_rules.md");
const LOCAL_CLEAN_ZH: &str = include_str!("s4/local_clean_zh.md");
const LOCAL_CLEAN_EN: &str = include_str!("s4/local_clean_en.md");
const OUTPUT_ZH: &str = include_str!("tpl/output_zh.md");
const OUTPUT_EN: &str = include_str!("tpl/output_en.md");
const SWITCH_HEAD: &str = include_str!("tpl/switch_head.md");

const TAIL: &str = r#"只输出 JSON：{"clean": "...", "output": "..."}"#;
const TAIL_PLAIN: &str = r#"只输出 JSON：{"clean": "..."}"#;
const TAIL_SWITCH: &str = r#"只输出 JSON：{"output": "..."}"#;

fn msg(role: &str, content: String) -> ChatMessage {
    ChatMessage { role: role.into(), content }
}

/// The template part: the template's instructions plus the output language.
fn output_section(lang: Lang, instructions: &str) -> String {
    let t = match lang {
        Lang::Zh => OUTPUT_ZH,
        Lang::En => OUTPUT_EN,
    };
    t.replace("{instructions}", instructions.trim())
}

/// One call per utterance: clean plus the template output (`{clean, output}`).
/// `instructions` None (plain) asks for the clean text only. `local` adds the
/// local false-start rule, as for the agent prompt.
pub fn build_template_messages(
    text: &str,
    vocab: &[String],
    lang: Lang,
    instructions: Option<&str>,
    local: bool,
) -> Vec<ChatMessage> {
    let mut sys = String::from(HEAD);
    sys.push_str(match instructions {
        Some(_) => "\n\n做两件事，输出一个 JSON。\n\n",
        None => "\n\n只做一件事，输出一个 JSON。\n\n",
    });
    sys.push_str(CLEAN_RULES);
    if local {
        sys.push('\n');
        sys.push_str(match lang {
            Lang::Zh => LOCAL_CLEAN_ZH,
            Lang::En => LOCAL_CLEAN_EN,
        });
    }
    match instructions {
        Some(ins) => {
            sys.push_str("\n\n二、");
            sys.push_str(&output_section(lang, ins));
            sys.push_str("\n\n");
            sys.push_str(TAIL);
        }
        None => {
            sys.push_str("\n\n");
            sys.push_str(TAIL_PLAIN);
        }
    }
    let head = if vocab.is_empty() { String::new() } else { format!("项目词汇（仅供参考）：{}\n", vocab.join(", ")) };
    vec![msg("system", sys), msg("user", format!("{head}<transcript>{text}</transcript>"))]
}

/// Template / language switch: the current clean text in, only `output` back.
pub fn build_output_messages(clean: &str, lang: Lang, instructions: &str) -> Vec<ChatMessage> {
    let sys = format!("{SWITCH_HEAD}\n\n{}\n\n{TAIL_SWITCH}", output_section(lang, instructions));
    vec![msg("system", sys), msg("user", format!("<clean>{clean}</clean>"))]
}
