mod common;

use common::golden;
use vprompt_core::text::normalize::{normalize, tokenize};
use vprompt_core::text::rules::spoken_fix;

fn strs(v: &serde_json::Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

#[test]
fn golden_rules() {
    let cases = golden("rules");
    let cases = cases.as_array().unwrap();
    assert!(!cases.is_empty());
    for c in cases {
        let input = c["input"].as_str().unwrap();
        assert_eq!(spoken_fix(input), c["expected"].as_str().unwrap(), "input: {input:?}");
    }
}

#[test]
fn golden_normalize() {
    let cases = golden("normalize");
    let cases = cases.as_array().unwrap();
    assert!(!cases.is_empty());
    for c in cases {
        let input = c["input"].as_str().unwrap();
        let fillers = strs(&c["fillers"]);
        let fillers: Vec<&str> = fillers.iter().map(String::as_str).collect();
        let got = normalize(input, &fillers);
        assert_eq!(got, c["expected"].as_str().unwrap(), "input: {input:?} fillers: {fillers:?}");
        assert_eq!(tokenize(&got), strs(&c["tokens"]), "tokens of {input:?}");
    }
}

#[test]
fn golden_tokenize() {
    for c in golden("tokenize").as_array().unwrap() {
        let input = c["input"].as_str().unwrap();
        assert_eq!(tokenize(input), strs(&c["expected"]), "input: {input:?}");
    }
}
