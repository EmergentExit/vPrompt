use vprompt_core::PromptContext;
use vprompt_core::check::output::{RefSource, find_additions, partial_field, postprocess_struct};

#[test]
fn partial_open_string_with_escape() {
    assert_eq!(
        partial_field(r#"{"clean":"加一个 \"x"#, "clean"),
        Some(("加一个 \"x".to_string(), false))
    );
}

#[test]
fn partial_closed_string() {
    assert_eq!(
        partial_field(r#"{"clean":"ok","structured":"#, "clean"),
        Some(("ok".to_string(), true))
    );
}

#[test]
fn partial_no_key_yet() {
    assert_eq!(partial_field("{", "clean"), None);
    assert_eq!(partial_field(r#"{"cle"#, "clean"), None);
}

#[test]
fn partial_key_inside_value_is_ignored() {
    let raw = r#"{"structured":"say \"clean\": no","clean":"yes"#;
    assert_eq!(partial_field(raw, "clean"), Some(("yes".to_string(), false)));
}

#[test]
fn partial_incomplete_escape_and_unicode() {
    assert_eq!(partial_field(r#"{"clean":"a\"#, "clean"), Some(("a".to_string(), false)));
    assert_eq!(partial_field(r#"{"clean":"a\u4f6"#, "clean"), Some(("a".to_string(), false)));
    assert_eq!(partial_field(r#"{"clean":"a你\n"}"#, "clean"), Some(("a你\n".to_string(), true)));
    assert_eq!(partial_field(r#"{"clean":"😀"#, "clean"), Some(("😀".to_string(), false)));
}

fn long_clean() -> String {
    // Includes a deictic cue: refs are only requested/filtered in when the
    // speaker refers to earlier context.
    "刚才那个报错：登录页面有个问题 提交按钮点了没反应 帮我看一下 LoginForm.vue 这个文件".to_string()
}

fn raw_with_refs(refs: &str) -> String {
    let clean = long_clean();
    format!(
        r###"{{"clean":"{clean}","structured":"## 问题\n{clean}","template":"bug","refs":{refs}}}"###
    )
}

#[test]
fn postprocess_refs_kept_only_if_quoted_from_context() {
    let ctx = PromptContext {
        agent_recent: "error:  cannot find\nvalue `foo`  in scope".into(),
        ..Default::default()
    };
    let raw = raw_with_refs(
        r#"[{"source":"agent","text":"cannot find value `foo` in scope"},
            {"source":"agent","text":"invented text"},
            {"source":"bogus","text":"x"},
            {"source":"git"},
            "junk"]"#,
    );
    let text = long_clean();
    let out = postprocess_struct(&text, &raw, &[], &ctx);
    assert_eq!(out.fallback, None);
    assert_eq!(out.refs.len(), 1);
    assert_eq!(out.refs[0].source, RefSource::Agent);
    assert_eq!(out.refs[0].text, "cannot find value `foo` in scope");
}

#[test]
fn refs_checked_against_their_own_source() {
    let ctx = PromptContext { terminal_tail: "npm ERR! code E404".into(), ..Default::default() };
    let raw = raw_with_refs(
        r#"[{"source":"terminal","text":"npm ERR! code E404"},{"source":"git","text":"npm ERR! code E404"}]"#,
    );
    let out = postprocess_struct(&long_clean(), &raw, &[], &ctx);
    assert_eq!(out.refs.len(), 1);
    assert_eq!(out.refs[0].source, RefSource::Terminal);
}

#[test]
fn context_names_count_as_known() {
    let known = vec!["handleLogin".to_string()];
    assert!(find_additions("看一下登录", "## 问题\n`handleLogin` 报错", &known).is_empty());
    assert_eq!(find_additions("看一下登录", "## 问题\n`handleLogin` 报错", &[]), vec!["handleLogin"]);
}

#[test]
fn short_input_has_no_refs() {
    let ctx = PromptContext { agent_recent: "some quoted line".into(), ..Default::default() };
    let raw = r###"{"clean":"修一下登录","structured":"## 任务\n修一下登录","template":"bug","refs":[{"source":"agent","text":"some quoted line"}]}"###;
    let out = postprocess_struct("修一下登录", raw, &[], &ctx);
    assert_eq!(out.template, "none");
    assert_eq!(out.structured, out.clean);
    assert!(out.refs.is_empty());
}

fn body(text: &str) -> String {
    format!("## 任务\n{text}")
}

#[test]
fn no_deictic_cue_drops_every_ref() {
    let text = "登录页面有个问题 提交按钮点了没反应 帮我看一下 LoginForm.vue 文件";
    let ctx = PromptContext { agent_recent: "error: cannot find value `foo` in scope".into(), ..Default::default() };
    let raw = serde_json::json!({
        "clean": text,
        "structured": body(text),
        "template": "bug",
        "refs": [{"source": "agent", "text": "error: cannot find value `foo` in scope"}],
    })
    .to_string();
    let out = postprocess_struct(text, &raw, &[], &ctx);
    assert!(out.refs.is_empty(), "{:?}", out.refs);
}

#[test]
fn ref_that_repeats_the_utterance_is_dropped() {
    let text = "刚才那个报错 登录页面提交按钮点了没反应 帮我看一下 LoginForm.vue";
    let ctx = PromptContext { agent_recent: text.into(), ..Default::default() };
    let raw = serde_json::json!({
        "clean": text,
        "structured": body(text),
        "template": "bug",
        "refs": [{"source": "agent", "text": text}],
    })
    .to_string();
    let out = postprocess_struct(text, &raw, &[], &ctx);
    assert!(out.refs.is_empty(), "the utterance is not context: {:?}", out.refs);
}

#[test]
fn genuine_reference_is_kept() {
    let text = "还是那个报错 帮我看看登录页面提交按钮为什么点了没反应";
    let ctx = PromptContext { terminal_tail: "npm ERR! code E404".into(), ..Default::default() };
    let raw = serde_json::json!({
        "clean": text,
        "structured": body(text),
        "template": "bug",
        "refs": [{"source": "terminal", "text": "npm ERR! code E404"}],
    })
    .to_string();
    let out = postprocess_struct(text, &raw, &[], &ctx);
    assert_eq!(out.refs.len(), 1);
    assert_eq!(out.refs[0].source, RefSource::Terminal);
}

#[test]
fn repeated_refs_are_deduped() {
    let text = "还是那个报错 帮我看看登录页面提交按钮为什么点了没反应";
    let ctx = PromptContext { terminal_tail: "npm ERR! code E404".into(), ..Default::default() };
    let raw = serde_json::json!({
        "clean": text,
        "structured": body(text),
        "template": "bug",
        "refs": [
            {"source": "terminal", "text": "npm ERR! code E404"},
            {"source": "terminal", "text": "npm  ERR!   code E404"},
        ],
    })
    .to_string();
    let out = postprocess_struct(text, &raw, &[], &ctx);
    assert_eq!(out.refs.len(), 1, "{:?}", out.refs);
}

#[test]
fn short_cue_utterance_keeps_refs() {
    // "还是那个报错" is shorter than SHORT_INPUT_CHARS but is exactly the
    // reference-heavy case refs exist for.
    let text = "还是那个报错";
    let ctx = PromptContext { terminal_tail: "npm ERR! code E404".into(), ..Default::default() };
    let raw = r###"{"clean":"还是那个报错","structured":"## 任务\n还是那个报错","template":"bug","refs":[{"source":"terminal","text":"npm ERR! code E404"}]}"###;
    let out = postprocess_struct(text, raw, &[], &ctx);
    assert_eq!(out.template, "none", "short inputs stay clean-only");
    assert_eq!(out.structured, out.clean);
    assert_eq!(out.refs.len(), 1, "{:?}", out.refs);
}

#[test]
fn postprocess_collapses_a_false_start() {
    let text = "帮我看一下脚本，跑完改完跑一下测试，有挂的告诉我";
    let raw = serde_json::json!({
        "clean": text,
        "structured": "## 任务\n帮我看一下脚本，改完跑一下测试，有挂的告诉我",
        "template": "bug",
        "refs": [],
    })
    .to_string();
    let out = postprocess_struct(text, &raw, &[], &PromptContext::default());
    assert_eq!(out.clean, "帮我看一下脚本，改完跑一下测试，有挂的告诉我");
    assert!(out.false_start);
}

#[test]
fn fallback_has_no_refs() {
    let ctx = PromptContext { agent_recent: "q".into(), ..Default::default() };
    let out = postprocess_struct("abc", "not json", &[], &ctx);
    assert!(out.fallback.is_some());
    assert!(out.refs.is_empty());
}
