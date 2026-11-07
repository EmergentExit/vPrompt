use vtext_core::PromptContext;
use vtext_core::check::output::{Fallback, enforce_fidelity, postprocess_struct};

const TEXT: &str = "登录页面有个问题，提交按钮点了没反应，你帮我看一下 LoginForm.vue";

fn raw(structured: &str) -> String {
    serde_json::json!({"clean": TEXT, "structured": structured, "template": "bug", "refs": []}).to_string()
}

#[test]
fn additions_fall_back_to_clean() {
    let known = vec!["LoginForm.vue".to_string()];
    let out = postprocess_struct(TEXT, &raw("## 问题\n提交按钮没反应\n\n## 涉及文件\n- @LoginForm.vue\n- @api/auth.ts"), &known, &PromptContext::default());
    assert!(!out.additions.is_empty());
    let out = enforce_fidelity(out);
    assert_eq!(out.fallback, Some(Fallback::Fidelity));
    assert_eq!(out.structured, TEXT);
    assert_eq!(out.clean, TEXT);
    assert_eq!(out.template, "none");
    assert!(out.refs.is_empty());
    // The identifiers stay so the overlay can say why.
    assert_eq!(out.additions, vec!["api", "auth.ts"]);
    assert_eq!(Fallback::Fidelity.as_str(), "fidelity");
}

#[test]
fn drops_fall_back_to_clean() {
    let out = enforce_fidelity(postprocess_struct(TEXT, &raw("## 问题\n看一下"), &[], &PromptContext::default()));
    assert_eq!(out.fallback, Some(Fallback::Fidelity));
    assert_eq!(out.structured, TEXT);
    assert_eq!(out.drops, vec!["LoginForm.vue"]);
}

#[test]
fn faithful_structured_is_kept() {
    let s = "## 问题\n提交按钮点了没反应\n\n## 涉及文件\n- @LoginForm.vue";
    let out = enforce_fidelity(postprocess_struct(TEXT, &raw(s), &[], &PromptContext::default()));
    assert_eq!(out.fallback, None);
    assert_eq!(out.structured, s);
    assert_eq!(out.template, "bug");
}

#[test]
fn other_fallbacks_are_untouched() {
    let out = enforce_fidelity(postprocess_struct(TEXT, "not json", &[], &PromptContext::default()));
    assert_eq!(out.fallback, Some(Fallback::BadJson));
}
