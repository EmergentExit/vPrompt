mod common;

use common::golden;
use serde_json::Value;
use vtext_core::PromptContext;
use vtext_core::prompt::lang::{Lang, resolve_output_lang, try_resolve_output_lang};
use vtext_core::prompt::schema::struct_schema;
use vtext_core::prompt::struct_prompt::{ChatMessage, PROMPT_VERSION, build_struct_messages};

fn strs(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn expected_messages(c: &Value) -> Vec<(String, String)> {
    c["expected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["role"].as_str().unwrap().to_string(), m["content"].as_str().unwrap().to_string()))
        .collect()
}

fn as_pairs(m: &[ChatMessage]) -> Vec<(String, String)> {
    m.iter().map(|m| (m.role.clone(), m.content.clone())).collect()
}

#[test]
fn golden_prompt_without_context() {
    let mut n = 0;
    for c in golden("prompt").as_array().unwrap() {
        let lang = c["input"]["lang"].as_str().unwrap();
        if c.get("error").is_some() {
            assert!(Lang::parse(lang).is_none(), "lang {lang:?} must be rejected");
            continue;
        }
        let lang = Lang::parse(lang).unwrap();
        let text = c["input"]["text"].as_str().unwrap();
        let msgs = build_struct_messages(text, &strs(&c["input"]["vocab"]), lang, None);
        assert_eq!(as_pairs(&msgs), expected_messages(c), "text: {text:?}");
        n += 1;
    }
    assert!(n > 10);
}

#[test]
fn context_block_appended() {
    let ctx = PromptContext {
        agent_recent: "我先看一下 cart.ts".into(),
        terminal_tail: "error[E0382]: borrow of moved value".into(),
        git_summary: "M src/cart.ts".into(),
    };
    for c in golden("prompt").as_array().unwrap() {
        if c.get("error").is_some() {
            continue;
        }
        let lang = Lang::parse(c["input"]["lang"].as_str().unwrap()).unwrap();
        let text = c["input"]["text"].as_str().unwrap();
        let vocab = strs(&c["input"]["vocab"]);
        let base = expected_messages(c);
        let msgs = build_struct_messages(text, &vocab, lang, Some(&ctx));
        assert_eq!(msgs.len(), base.len());
        let sys = &msgs[0].content;
        let extra = sys.strip_prefix(base[0].1.as_str()).expect("system = golden system + section");
        assert!(extra.contains("<context>"));
        let (verbatim, only_transcript, resolve) = match lang {
            Lang::Zh => ("逐字", "只能来自 <transcript>", "刚才/那个/第二个/那个报错"),
            Lang::En => ("verbatim", "only from the <transcript>", "刚才/那个/第二个/那个报错"),
        };
        if vtext_core::refs::has_deictic_cue(text) {
            assert!(extra.contains("refs") && extra.contains(verbatim), "{extra}");
        } else {
            // No reference to resolve: the schema still requires refs, so it
            // must be an empty array; no verbatim-quote instruction.
            assert!(extra.contains("\"refs\": []"), "{extra}");
            assert!(!extra.contains(verbatim), "{extra}");
        }
        assert!(extra.contains(only_transcript), "{extra}");
        assert!(extra.contains(resolve), "{extra}");
        // Few-shot turns are untouched; only the final user message changes.
        assert_eq!(as_pairs(&msgs[1..msgs.len() - 1]), base[1..base.len() - 1]);
        let user = &msgs.last().unwrap().content;
        assert!(user.contains("<transcript>") && user.contains(text));
        assert!(user.contains("<context>") && user.contains("cart.ts") && user.contains("E0382"));
    }
}

#[test]
fn empty_context_fields_are_omitted() {
    let ctx = PromptContext { agent_recent: "AGENT_TEXT".into(), ..Default::default() };
    let user = build_struct_messages("hello", &[], Lang::En, Some(&ctx)).pop().unwrap().content;
    assert!(user.contains("AGENT_TEXT"));
    assert!(!user.contains("terminal") && !user.contains("git"), "{user}");
    // An all-empty context behaves exactly like no context.
    let empty = PromptContext::default();
    assert_eq!(
        build_struct_messages("hello", &[], Lang::Zh, Some(&empty)),
        build_struct_messages("hello", &[], Lang::Zh, None)
    );
}

#[test]
fn golden_lang() {
    let mut n = 0;
    for c in golden("lang").as_array().unwrap() {
        let setting = c["input"]["setting"].as_str().unwrap();
        let id = c["input"]["ui_langid"].as_u64().map(|v| v as u16);
        if c.get("error").is_some() {
            assert!(try_resolve_output_lang(setting, id).is_err(), "setting {setting:?}");
            continue;
        }
        let want = Lang::parse(c["expected"].as_str().unwrap()).unwrap();
        assert_eq!(try_resolve_output_lang(setting, id).unwrap(), want, "{setting:?} {id:?}");
        assert_eq!(resolve_output_lang(setting, id), want);
        n += 1;
    }
    assert!(n > 20);
}

#[test]
fn prompt_version() {
    assert_eq!(PROMPT_VERSION, "d3");
}

fn check_strict(obj: &Value, path: &str) {
    if obj["type"] == "object" {
        assert_eq!(obj["additionalProperties"], Value::Bool(false), "{path}");
        let props: Vec<&String> = obj["properties"].as_object().unwrap().keys().collect();
        let mut req: Vec<String> = strs(&obj["required"]);
        let mut p: Vec<String> = props.into_iter().cloned().collect();
        req.sort();
        p.sort();
        assert_eq!(req, p, "{path}: every property must be required");
        for (k, v) in obj["properties"].as_object().unwrap() {
            check_strict(v, &format!("{path}.{k}"));
        }
    }
    if obj["type"] == "array" {
        check_strict(&obj["items"], &format!("{path}[]"));
    }
}

#[test]
fn strict_schema_satisfies_openai_rules() {
    let s = struct_schema(true);
    check_strict(&s, "$");
    let item = &s["properties"]["refs"]["items"];
    assert_eq!(strs(&item["properties"]["source"]["enum"]), ["agent", "terminal", "git"]);
    assert_eq!(item["properties"]["text"]["type"], "string");
    assert_eq!(strs(&s["properties"]["template"]["enum"]).len(), 7);
}

#[test]
fn loose_schema_has_refs() {
    let s = struct_schema(false);
    assert_eq!(strs(&s["required"]), ["clean", "structured", "template"]);
    assert_eq!(s["properties"]["refs"]["type"], "array");
    assert_eq!(strs(&s["properties"]["refs"]["items"]["properties"]["source"]["enum"]), ["agent", "terminal", "git"]);
}
