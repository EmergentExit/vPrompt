use vprompt_core::PromptContext;
use vprompt_core::check::output::{Fallback, StructOut, enforce_fidelity, postprocess_struct};

const TEXT: &str = "登录页面有个问题，提交按钮点了没反应，你帮我看一下 LoginForm.vue";

fn raw_for(clean: &str, structured: &str, refs: serde_json::Value) -> String {
    serde_json::json!({"clean": clean, "structured": structured, "template": "bug", "refs": refs}).to_string()
}

fn check(transcript: &str, clean: &str, structured: &str, known: &[&str], ctx: &PromptContext) -> StructOut {
    check_refs(transcript, clean, structured, known, ctx, serde_json::json!([]))
}

fn check_refs(
    transcript: &str,
    clean: &str,
    structured: &str,
    known: &[&str],
    ctx: &PromptContext,
    refs: serde_json::Value,
) -> StructOut {
    let known: Vec<String> = known.iter().map(|s| s.to_string()).collect();
    let out = postprocess_struct(transcript, &raw_for(clean, structured, refs), &known, ctx);
    enforce_fidelity(out, transcript, &known)
}

fn shipped(name: &str) -> String {
    let p = format!("{}/src/prompt/s4/{name}.md", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap().trim().to_string()
}

#[test]
fn shipped_english_example_has_no_additions() {
    let (clean, en) = (shipped("ex1_clean"), shipped("ex1_en"));
    let out = check(&clean, &clean, &en, &[], &PromptContext::default());
    assert_eq!(out.fallback, None);
    assert!(!out.suspect, "{out:?}");
    assert!(out.additions.is_empty(), "{:?}", out.additions);
    assert!(out.drops.is_empty(), "{:?}", out.drops);
    assert_eq!(out.structured, en);
}

#[test]
fn shipped_chinese_example_has_no_additions() {
    let (clean, zh) = (shipped("ex1_clean"), shipped("ex1_zh"));
    let out = check(&clean, &clean, &zh, &[], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
}

#[test]
fn plain_english_words_are_not_additions() {
    let s = "## Task\nFix the login page, e.g. the submit button, i.e. nothing happens.\n\n- Run tests and/or update README\n@LoginForm.vue";
    let out = check(TEXT, TEXT, s, &[], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
    assert!(out.additions.is_empty(), "{:?}", out.additions);
}

#[test]
fn full_path_completion_passes() {
    let s = "## 涉及文件\n- @src/views/LoginForm.vue\n- `src\\views\\LoginForm.vue`";
    let out = check(TEXT, TEXT, s, &[], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
    assert_eq!(out.fallback, None);
    assert_eq!(out.structured, s);
}

#[test]
fn path_completion_by_stem_or_known_name_passes() {
    // Said as a bare name, written as a path with another extension (stem match).
    let said = "你帮我看一下 LoginForm 这个组件为什么提交没反应，另外别改样式";
    let out = check(said, said, "## 任务\n看 @src/views/LoginForm.vue 提交没反应", &[], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
    // Said in words, the path's file name is a known context name.
    let said = "登录表单的提交按钮点了没反应，你帮我看一下是怎么回事，别改样式";
    let out = check(said, said, "## 任务\n看 @src/views/LoginForm.vue", &["LoginForm.vue"], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
    // A path to a file that is neither said nor known is an addition.
    let out = check(said, said, "## 任务\n看 @src/views/Other.vue", &["LoginForm.vue"], &PromptContext::default());
    assert_eq!(out.additions, vec!["src/views/Other.vue"]);
}

#[test]
fn context_only_name_in_body_is_suspect_but_kept() {
    let said = "提交按钮点了没反应，你帮我看一下为什么，别改样式，改完跑一下测试";
    let body = "## 任务\n修复 `parseHeader` 里提交没反应的问题";
    let out = check(said, said, body, &["parseHeader"], &PromptContext::default());
    assert!(out.suspect);
    assert_eq!(out.fallback, None);
    assert_eq!(out.additions, vec!["parseHeader"]);
    assert_eq!(out.structured, body);
    assert_eq!(out.template, "bug");
}

#[test]
fn same_name_in_refs_passes() {
    let said = "刚才那个报错：提交按钮点了没反应，你帮我看一下为什么，别改样式，改完跑一下测试";
    let ctx = PromptContext { agent_recent: "the bug is in parseHeader, it drops the cookie".into(), ..Default::default() };
    let refs = serde_json::json!([{"source": "agent", "text": "the bug is in parseHeader, it drops the cookie"}]);
    let out = check_refs(said, said, "## 任务\n修复提交没反应的问题", &["parseHeader"], &ctx, refs);
    assert!(!out.suspect, "{out:?}");
    assert_eq!(out.refs.len(), 1);
}

#[test]
fn invented_names_are_suspect() {
    let s = "## 问题\n提交按钮没反应\n\n## 涉及文件\n- @LoginForm.vue\n- @auth.ts\n- 调用 getUser()";
    let out = check(TEXT, TEXT, s, &["LoginForm.vue"], &PromptContext::default());
    assert!(out.suspect);
    assert_eq!(out.fallback, None);
    assert_eq!(out.additions, vec!["auth.ts", "getUser()"]);
    assert_eq!(out.structured, s);
    assert_eq!(out.clean, TEXT);
}

#[test]
fn invented_flag_and_snake_name_are_suspect() {
    let s = "## 任务\n运行 `cargo test --no-fail-fast`，然后检查 load_settings";
    let out = check(TEXT, TEXT, s, &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["--no-fail-fast", "load_settings"]);
}

#[test]
fn said_names_pass_with_hotword_fixed_transcript() {
    // The clean text lost the name, but the transcript (after hotword fixing) has it.
    let transcript = "提交按钮点了没反应，你帮我看一下 LoginForm.vue 为什么，别改样式";
    let clean = "提交按钮点了没反应，你帮我看一下登录表单为什么，别改样式";
    let out = check(transcript, clean, "## 任务\n看 @LoginForm.vue", &[], &PromptContext::default());
    assert!(!out.suspect, "{out:?}");
}

#[test]
fn drops_are_suspect_but_kept() {
    let out = check(TEXT, TEXT, "## 问题\n提交按钮点了没反应，帮忙看一下为什么这样", &[], &PromptContext::default());
    assert!(out.suspect);
    assert_eq!(out.fallback, None);
    assert_eq!(out.drops, vec!["LoginForm.vue"]);
    assert_ne!(out.structured, TEXT);
}

#[test]
fn made_up_number_is_suspect() {
    let out = check(TEXT, TEXT, "## 问题\n提交按钮点了没反应，等待 8.0 秒，看一下 @LoginForm.vue", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["8.0"]);
    assert!(out.suspect);
}

#[test]
fn faithful_structured_is_kept() {
    let s = "## 问题\n提交按钮点了没反应\n\n## 涉及文件\n- @LoginForm.vue";
    let out = check(TEXT, TEXT, s, &[], &PromptContext::default());
    assert_eq!(out.fallback, None);
    assert!(!out.suspect);
    assert_eq!(out.structured, s);
    assert_eq!(out.template, "bug");
}

#[test]
fn hard_fallbacks_are_untouched() {
    let out = enforce_fidelity(postprocess_struct(TEXT, "not json", &[], &PromptContext::default()), TEXT, &[]);
    assert_eq!(out.fallback, Some(Fallback::BadJson));
    assert!(!out.suspect);
}

#[test]
fn list_markers_are_not_additions() {
    let s = "## 具体要求\n1. 提交按钮没反应\n2) 看一下 @LoginForm.vue\n  3. 别改样式\n4、跑测试";
    let out = check(TEXT, TEXT, s, &[], &PromptContext::default());
    assert!(out.additions.is_empty(), "{:?}", out.additions);
    // A number inside a line is still checked.
    let out = check(TEXT, TEXT, "## 问题\n1. 等 3 秒提交按钮没反应，看 @LoginForm.vue", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["3"]);
}

#[test]
fn cjk_after_a_dot_is_a_marker_but_a_year_is_not_stripped() {
    // "1.提交" is a numbered item with no space.
    let out = check(TEXT, TEXT, "## 要求\n1.提交按钮没反应", &[], &PromptContext::default());
    assert!(out.additions.is_empty(), "{:?}", out.additions);
    // "2026." is a year followed by a period, not a list marker: keep checking the number.
    let out = check(TEXT, TEXT, "## 背景\n2026. 年的计划", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["2026"]);
}

#[test]
fn adjacent_numerals_accept_both_digits() {
    let said = "提交按钮点了没反应，大概三四个文件有问题，另外有五六十行重复，你看一下 LoginForm.vue";
    for (body, want) in [
        ("## 问题\n大概 3 到 4 个文件，看 @LoginForm.vue", vec![]),
        ("## 问题\n约 3-4 个文件，50 到 60 行重复，看 @LoginForm.vue", vec![]),
        ("## 问题\n约 5 个文件，看 @LoginForm.vue", vec!["5"]),
    ] {
        let out = check(said, said, body, &[], &PromptContext::default());
        assert_eq!(out.additions, want, "{body}");
    }
}

#[test]
fn approximation_pair_does_not_hide_an_invented_concatenation() {
    let said = "提交按钮点了没反应，大概三四个文件有问题，你看一下 LoginForm.vue";
    // "三四个" means 3 or 4; writing 34 is an invented number and must stay an addition.
    let out = check(said, said, "## 问题\n大概 34 个文件有问题，看 @LoginForm.vue", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["34"]);
    let said = "提交按钮点了没反应，大概七八个文件有问题，你看一下 LoginForm.vue";
    let out = check(said, said, "## 问题\n大概 78 个文件有问题，看 @LoginForm.vue", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["78"]);
}

#[test]
fn positional_numerals_are_read_as_digits() {
    let said = "提交按钮点了没反应，把年份改成二零二六，版本号写一零四，你看一下 LoginForm.vue";
    let out = check(said, said, "## 要求\n年份改成 2026，版本 104，看 @LoginForm.vue", &[], &PromptContext::default());
    assert!(out.additions.is_empty(), "{:?}", out.additions);
    let out = check(said, said, "## 要求\n年份改成 2025，看 @LoginForm.vue", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["2025"]);
}

#[test]
fn bare_file_name_needs_its_full_name_said() {
    let said = "提交按钮点了没反应，你看一下 auth 模块和 config 里的超时设置，别改样式";
    // Only the stem was said: a bare file name is an addition, a path completes it.
    let out = check(said, said, "## 涉及文件\n- `auth.ts`\n- `config.yaml`", &[], &PromptContext::default());
    assert_eq!(out.additions, vec!["auth.ts", "config.yaml"]);
    let out = check(said, said, "## 涉及文件\n- @src/auth.ts\n- @conf/config.yaml", &[], &PromptContext::default());
    assert!(out.additions.is_empty(), "{:?}", out.additions);
    // The full name, or the file name of a said path, passes.
    let said = "提交按钮点了没反应，你看一下 auth.ts 和 src/conf/config.yaml，别改样式";
    let out = check(said, said, "## 涉及文件\n- `auth.ts`\n- `config.yaml`", &[], &PromptContext::default());
    assert!(out.additions.is_empty(), "{:?}", out.additions);
}
