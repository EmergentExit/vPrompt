mod common;

use common::golden;
use vprompt_core::text::matcher::HotwordMatcher;
use vprompt_core::text::phonetic::{join_split_vocab, phonetic_key};

fn strs(v: &serde_json::Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

#[test]
fn golden_phonetic_key() {
    let cases = golden("phonetic");
    assert!(!cases.as_array().unwrap().is_empty());
    for c in cases.as_array().unwrap() {
        let input = c["input"].as_str().unwrap();
        assert_eq!(phonetic_key(input), c["expected"].as_str().unwrap(), "input: {input:?}");
    }
}

#[test]
fn claude_sounds_like_cloud() {
    assert_eq!(phonetic_key("克劳德"), phonetic_key("Claude"));
    assert_eq!(phonetic_key("Claude"), "KLT");
}

#[test]
fn golden_join_split() {
    let cases = golden("join_split");
    assert!(!cases.as_array().unwrap().is_empty());
    for c in cases.as_array().unwrap() {
        let text = c["input"]["text"].as_str().unwrap();
        let vocab = strs(&c["input"]["vocab"]);
        assert_eq!(join_split_vocab(text, &vocab), c["expected"].as_str().unwrap(), "text: {text:?}");
    }
}

#[test]
fn golden_matcher() {
    let cases = golden("matcher");
    assert!(!cases.as_array().unwrap().is_empty());
    for c in cases.as_array().unwrap() {
        let text = c["input"]["text"].as_str().unwrap();
        let vocab = strs(&c["input"]["vocab"]);
        let m = HotwordMatcher::new(&vocab, 0.85, 0.6);
        let got = m.apply(text);
        let exp = &c["expected"];
        assert_eq!(got.text, exp["text"].as_str().unwrap(), "text: {text:?}");
        assert_eq!(got.candidates, strs(&exp["candidates"]), "candidates of {text:?}");
        let er = exp["replaced"].as_array().unwrap();
        assert_eq!(got.replaced.len(), er.len(), "replaced count of {text:?}");
        for (g, e) in got.replaced.iter().zip(er) {
            // Positions are char (code point) indices, like Python's.
            assert_eq!(g.start as u64, e["start"].as_u64().unwrap(), "start of {text:?}");
            assert_eq!(g.end as u64, e["end"].as_u64().unwrap(), "end of {text:?}");
            assert_eq!(g.source, e["source"].as_str().unwrap());
            assert_eq!(g.hotword, e["hotword"].as_str().unwrap());
            assert!((g.score - e["score"].as_f64().unwrap()).abs() < 1e-9, "score of {text:?}");
        }
    }
}
