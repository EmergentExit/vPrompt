//! Whether an utterance points at the screen context, and noise filtering for
//! the refs the model claims to quote.
//!
//! Refs are only requested when the speaker actually refers to something
//! (刚才/那个/还是那个…); a ref that merely repeats the utterance is noise.

use crate::text::normalize::normalize;

/// Deictic cues (zh) that mean the speaker is pointing at earlier context.
const ZH_CUES: [&str; 12] = [
    "刚才", "刚刚", "那个", "这个", "上面", "第二个", "第一个", "还是那个", "我改的", "那次",
    "上一条", "前面",
];

/// English equivalents. Bare "that"/"those" are ordinary English; a deictic
/// noun phrase is required.
const EN_CUES: [&str; 17] = [
    "the one", "that one", "that file", "that error", "that function", "that change", "that line",
    "that code", "that message", "that part", "those files", "those lines", "those changes",
    "just now", "earlier", "same one", "last time",
];

/// True when the utterance refers to earlier context. "报错" alone is not a
/// cue (it needs a pointer such as 那个/刚才, which is covered above).
pub fn has_deictic_cue(text: &str) -> bool {
    let lower = text.to_lowercase();
    if ZH_CUES.iter().any(|c| lower.contains(c)) {
        return true;
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
    let padded = format!(" {} ", words.join(" "));
    EN_CUES.iter().any(|c| padded.contains(&format!(" {c} ")))
}

/// Comparison form: normalized, whitespace removed (CJK text often has no
/// spaces; whitespace differences must not defeat containment checks).
pub fn compare_form(text: &str) -> String {
    normalize(text, &[]).chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether `needle` is contained in, or ≥80% similar to a same-length span of,
/// `hay` (both already in `compare_form`).
pub fn echoes(needle: &str, hay: &str) -> bool {
    if needle.is_empty() || hay.is_empty() {
        return false;
    }
    let n: Vec<char> = needle.chars().collect();
    let h: Vec<char> = hay.chars().collect();
    if h.len() >= n.len() && h.windows(n.len()).any(|w| w == n.as_slice()) {
        return true;
    }
    // Short fragments are matched by containment only; a 1–2 char "similarity"
    // would be meaningless.
    if n.len() < 6 {
        return false;
    }
    let best = if h.len() >= n.len() {
        h.windows(n.len()).map(|w| w.iter().zip(&n).filter(|(a, b)| a == b).count()).max().unwrap_or(0)
    } else {
        h.iter().zip(&n).filter(|(a, b)| a == b).count()
    };
    best as f64 / n.len() as f64 >= 0.8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deictic_cues_zh_en() {
        for text in [
            "还是那个报错",
            "刚才那个文件",
            "看第二个",
            "上面说的那个",
            "我改的这里",
            "that error again",
            "look at that file",
            "fix the one above",
            "just now it failed",
        ] {
            assert!(has_deictic_cue(text), "{text}");
        }
        for text in [
            "把登录按钮改成蓝色并补一个单元测试",
            "这里报错了请修复一下并补充测试",
            "add a happy path test for the parser",
            "the batch process should log errors",
            "that build is slow but fine",
        ] {
            assert!(!has_deictic_cue(text), "{text}");
        }
    }

    #[test]
    fn echo_detection_uses_containment_and_similarity() {
        let t = compare_form("登录页面有个问题 提交按钮点了没反应");
        assert!(echoes(&compare_form("提交按钮点了没反应"), &t));
        // ≥80% similar span (one character differs out of ten).
        assert!(echoes(&compare_form("提交按钮点了没反X"), &t));
        assert!(!echoes(&compare_form("把按钮颜色改成蓝色"), &t));
        // Very short fragments need exact containment.
        assert!(echoes("按钮", &compare_form("按钮的颜色")));
        assert!(!echoes("颜色", &compare_form("提交按钮")));
    }
}
