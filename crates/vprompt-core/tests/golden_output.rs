mod common;

use common::golden;
use serde_json::Value;
use vprompt_core::PromptContext;
use vprompt_core::check::output::{
    clean_output, find_additions, find_drops, parse_struct, postprocess_struct, ratio_ok,
};

fn cases(name: &str) -> Vec<Value> {
    let all = golden("output");
    let v: Vec<Value> = all.as_array().unwrap().iter().filter(|c| c["fn"] == name).cloned().collect();
    assert!(!v.is_empty(), "no golden cases for {name}");
    v
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

#[test]
fn golden_clean_output() {
    for c in cases("clean_output") {
        let raw = c["input"]["raw"].as_str().unwrap();
        assert_eq!(clean_output(raw), c["expected"].as_str().unwrap(), "raw: {raw:?}");
    }
}

#[test]
fn golden_ratio_ok() {
    for c in cases("ratio_ok") {
        let (s, o) = (c["input"]["src"].as_str().unwrap(), c["input"]["out"].as_str().unwrap());
        assert_eq!(ratio_ok(s, o), c["expected"].as_bool().unwrap(), "src: {s:?} out: {o:?}");
    }
}

#[test]
fn golden_parse_struct() {
    for c in cases("parse_struct") {
        let raw = c["input"]["raw"].as_str().unwrap();
        let got = parse_struct(raw);
        if c["error"].as_bool().unwrap_or(false) {
            assert!(got.is_err(), "raw: {raw:?}");
            continue;
        }
        let p = got.unwrap_or_else(|e| panic!("raw {raw:?}: {e:?}"));
        let e = c["expected"].as_array().unwrap();
        assert_eq!(p.clean, e[0].as_str().unwrap());
        assert_eq!(p.structured, e[1].as_str().unwrap());
        assert_eq!(p.template, e[2].as_str().unwrap());
        assert!(p.refs.is_empty());
    }
}

#[test]
fn golden_find_additions() {
    for c in cases("find_additions") {
        let i = &c["input"];
        let got = find_additions(i["clean"].as_str().unwrap(), i["structured"].as_str().unwrap(), &strs(&i["vocab"]));
        assert_eq!(got, strs(&c["expected"]), "input: {i}");
    }
}

#[test]
fn golden_find_drops() {
    for c in cases("find_drops") {
        let i = &c["input"];
        let got = find_drops(i["clean"].as_str().unwrap(), i["structured"].as_str().unwrap());
        assert_eq!(got, strs(&c["expected"]), "input: {i}");
    }
}

#[test]
fn golden_postprocess_struct() {
    for c in cases("postprocess_struct") {
        let i = &c["input"];
        let out = postprocess_struct(
            i["text"].as_str().unwrap(),
            i["raw"].as_str().unwrap(),
            &strs(&i["vocab"]),
            &PromptContext::default(),
        );
        let e = &c["expected"];
        assert_eq!(out.clean, e["clean"].as_str().unwrap(), "input: {i}");
        assert_eq!(out.structured, e["structured"].as_str().unwrap());
        assert_eq!(out.template, e["template"].as_str().unwrap());
        assert_eq!(out.fallback.map(|f| f.as_str()), e["fallback"].as_str());
        assert_eq!(out.additions, strs(&e["additions"]));
        assert_eq!(out.drops, strs(&e["drops"]));
        assert!(out.refs.is_empty());
    }
}
