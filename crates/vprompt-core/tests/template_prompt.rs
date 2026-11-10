use vprompt_core::check::output::{Fallback, parse_output, postprocess_template};
use vprompt_core::prompt::lang::Lang;
use vprompt_core::prompt::schema::{output_schema, struct_schema, template_schema};
use vprompt_core::prompt::template_prompt::{build_output_messages, build_template_messages};
use vprompt_core::template::builtin_instructions;

const CLEAN_RULES: &str = include_str!("../src/prompt/s4/clean_rules.md");

#[test]
fn template_prompt_has_clean_rules_instructions_and_output_json() {
    let ins = builtin_instructions("email").unwrap();
    let vocab = vec!["Piazza".to_string()];
    let m = build_template_messages("嗯帮我跟老师说一下作业晚交两天", &vocab, Lang::Zh, Some(ins), false);
    assert_eq!(m.len(), 2, "system + user, no agent examples");
    assert_eq!(m[0].role, "system");
    let sys = &m[0].content;
    assert!(sys.contains(CLEAN_RULES), "the same clean rules apply");
    assert!(sys.contains(ins));
    assert!(sys.contains(r#"{"clean": "...", "output": "..."}"#), "{sys}");
    assert!(!sys.contains("structured") && !sys.contains("refs"), "{sys}");
    assert!(!sys.contains("English"), "zh output: {sys}");
    assert!(!sys.contains("编程助手"), "not the agent framing: {sys}");
    assert_eq!(m[1].content, "项目词汇（仅供参考）：Piazza\n<transcript>嗯帮我跟老师说一下作业晚交两天</transcript>");
    assert!(!m[1].content.contains("<context>"));

    let en = build_template_messages("x", &[], Lang::En, Some(ins), false);
    assert!(en[0].content.contains("English"), "{}", en[0].content);
    assert_eq!(en[1].content, "<transcript>x</transcript>");
}

#[test]
fn plain_is_clean_only_and_local_adds_the_false_start_rule() {
    let m = build_template_messages("x", &[], Lang::Zh, None, false);
    assert!(m[0].content.contains(CLEAN_RULES));
    assert!(m[0].content.contains(r#"{"clean": "..."}"#), "{}", m[0].content);
    assert!(!m[0].content.contains("output"), "{}", m[0].content);
    let local = build_template_messages("x", &[], Lang::Zh, Some("写成一条短消息"), true);
    assert!(local[0].content.contains(include_str!("../src/prompt/s4/local_clean_zh.md")));
    assert!(local[0].content.contains("写成一条短消息"));
}

#[test]
fn switch_prompt_takes_the_clean_text_and_returns_only_output() {
    let m = build_output_messages("请帮我问一下 Q3 的截止日期。", Lang::En, "一条 Teams 消息");
    assert_eq!(m.len(), 2);
    assert!(m[0].content.contains("一条 Teams 消息"));
    assert!(m[0].content.contains("English"));
    assert!(m[0].content.contains(r#"{"output": "..."}"#), "{}", m[0].content);
    assert!(!m[0].content.contains(r#""clean""#));
    assert_eq!(m[1].content, "<clean>请帮我问一下 Q3 的截止日期。</clean>");
}

#[test]
fn template_schemas_are_separate_and_struct_schema_is_unchanged() {
    let s = template_schema(true);
    assert_eq!(s["required"], serde_json::json!(["clean", "output"]));
    assert_eq!(s["additionalProperties"], false);
    assert!(s["properties"].get("refs").is_none());
    let plain = template_schema(false);
    assert_eq!(plain["required"], serde_json::json!(["clean", "output"]));
    assert!(plain.get("additionalProperties").is_none());
    let o = output_schema(true);
    assert_eq!(o["required"], serde_json::json!(["output"]));
    assert_eq!(o["additionalProperties"], false);
    // The agent schema keeps its shape.
    assert_eq!(struct_schema(true)["required"], serde_json::json!(["clean", "structured", "template", "refs"]));
}

const SAID: &str = "帮我跟王老师说一下作业我要晚交两天因为生病了";

#[test]
fn template_output_is_parsed_without_refs_or_fidelity() {
    let raw = serde_json::json!({
        "clean": "帮我跟王老师说一下，作业我要晚交两天，因为生病了。",
        "output": "主题：作业延期申请\n\n王老师，您好：\n\n我因为生病，作业需要晚交两天。\n\n谢谢！\n[你的名字]",
    })
    .to_string();
    let o = postprocess_template(SAID, &raw, "email");
    assert_eq!(o.fallback, None);
    assert_eq!(o.clean, "帮我跟王老师说一下，作业我要晚交两天，因为生病了。");
    assert!(o.structured.starts_with("主题：作业延期申请"));
    assert_eq!(o.template, "email");
    assert!(o.refs.is_empty() && !o.suspect && o.additions.is_empty() && o.drops.is_empty());
}

#[test]
fn short_inputs_still_get_a_template_output() {
    let raw = r#"{"clean": "好的，马上到。", "output": "好的，马上到！"}"#;
    let o = postprocess_template("好的马上到", raw, "teams");
    assert_eq!(o.fallback, None);
    assert_eq!(o.structured, "好的，马上到！");
    assert_eq!(o.template, "teams");
}

#[test]
fn bad_or_partial_template_replies_fall_back() {
    let o = postprocess_template(SAID, "{not json", "email");
    assert_eq!(o.fallback, Some(Fallback::BadJson));
    assert_eq!(o.clean, SAID);
    // Missing output: the clean text stands in.
    let o = postprocess_template(SAID, r#"{"clean": "帮我跟王老师说一下，作业我要晚交两天，因为生病了。"}"#, "email");
    assert_eq!(o.fallback, None);
    assert_eq!(o.structured, o.clean);
    // The clean text answered instead of cleaning: ratio fallback.
    let o = postprocess_template(SAID, r#"{"clean": "好", "output": "好"}"#, "email");
    assert_eq!(o.fallback, Some(Fallback::Ratio));
}

#[test]
fn plain_result_is_clean_only() {
    let o = postprocess_template(SAID, r#"{"clean": "帮我跟王老师说一下，作业我要晚交两天，因为生病了。"}"#, "plain");
    assert_eq!(o.template, "none", "single column");
    assert_eq!(o.structured, o.clean);
}

#[test]
fn switch_reply_is_the_output_field() {
    assert_eq!(parse_output(r#"{"output": " Hi John,\nsee you at 3. "}"#).as_deref(), Some("Hi John,\nsee you at 3."));
    assert_eq!(parse_output("```json\n{\"output\": \"ok\"}\n```").as_deref(), Some("ok"));
    assert_eq!(parse_output(r#"{"output": ""}"#), None);
    assert_eq!(parse_output("nope"), None);
}

#[test]
fn double_wrapped_output_is_unwrapped() {
    let raw = r#"{"output": "{\"output\":\"Hi, ok\"}"}"#;
    assert_eq!(parse_output(raw).as_deref(), Some("Hi, ok"));
    let main = r#"{"clean": "Hi ok.", "output": "{\"output\":\"Hello ok.\"}"}"#;
    assert_eq!(postprocess_template("hi ok", main, "teams").structured, "Hello ok.");
}
