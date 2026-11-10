//! Output language of non-agent templates: follow the page (window title),
//! else the spoken language.

use crate::prompt::lang::Lang;

/// Site names say nothing about the page language.
const BRANDS: &[&str] = &["Microsoft Teams", "Gmail", "Outlook", "Piazza", "LinkedIn"];

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}')
}

fn is_latin(c: char) -> bool {
    c.is_alphabetic() && !is_cjk(c)
}

/// (CJK characters, Latin letters, Latin words).
fn counts(s: &str) -> (usize, usize, usize) {
    let (mut cjk, mut letters, mut words, mut in_word) = (0, 0, 0, false);
    for c in s.chars() {
        if is_cjk(c) {
            cjk += 1;
        }
        let latin = is_latin(c);
        if latin {
            letters += 1;
            if !in_word {
                words += 1;
            }
        }
        in_word = latin;
    }
    (cjk, letters, words)
}

/// The title without the browser's own text (name, Edge profile, "and N more
/// pages"), site names and e-mail addresses.
fn page_part(title: &str) -> String {
    let mut t = super::title::page_segments(title, true).join(" - ");
    for b in BRANDS {
        t = t.replace(b, " ");
    }
    t.split_whitespace().filter(|w| !w.contains('@')).collect::<Vec<_>>().join(" ")
}

/// Language the window title clearly is, or None when it is mixed / empty:
/// >= 30% CJK among letters and CJK is zh; >= 3 Latin words with < 10% CJK is en.
pub fn title_lang(title: &str) -> Option<Lang> {
    let (cjk, letters, words) = counts(&page_part(title));
    let total = cjk + letters;
    if total == 0 {
        return None;
    }
    let share = cjk as f64 / total as f64;
    if share >= 0.3 {
        Some(Lang::Zh)
    } else if words >= 3 && share < 0.1 {
        Some(Lang::En)
    } else {
        None
    }
}

/// Majority script of the transcript (CJK characters against Latin words; a tie is zh),
/// or None when it has no letters.
pub fn spoken_lang(transcript: &str) -> Option<Lang> {
    let (cjk, _, words) = counts(transcript);
    match (cjk, words) {
        (0, 0) => None,
        (c, w) if c >= w => Some(Lang::Zh),
        _ => Some(Lang::En),
    }
}

/// Title first, then the transcript, then `fallback` (the Settings language).
pub fn page_lang(title: Option<Lang>, transcript: &str, fallback: Lang) -> Lang {
    title.or_else(|| spoken_lang(transcript)).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_titles_are_zh() {
        assert_eq!(title_lang("收件箱 - 邮件 — Mozilla Firefox"), Some(Lang::Zh));
        // Browser suffix, brand names and the address do not count against it.
        assert_eq!(title_lang("收件箱 (12) - name@gmail.com - Gmail - Google Chrome"), Some(Lang::Zh));
        assert_eq!(title_lang("关于 Rust 异步的问题 | Piazza"), Some(Lang::Zh));
    }

    #[test]
    fn edge_and_chrome_chrome_text_does_not_count() {
        // Multi-tab tail and profile name are browser text, not the page.
        assert_eq!(title_lang("Inbox - Gmail and 12 more pages - Personal - Microsoft\u{200b} Edge"), None);
        assert_eq!(title_lang("Inbox - Gmail and 1 more page - Work - Microsoft Edge"), None);
        assert_eq!(title_lang("收件箱 - Gmail 和另外 12 个页面 - 个人 - Microsoft\u{200b} Edge"), Some(Lang::Zh));
        assert_eq!(title_lang("收件箱 - Gmail - Personal - Microsoft\u{200b} Edge"), Some(Lang::Zh));
        assert_eq!(title_lang("收件箱 (3) - me@gmail.com - Gmail - Google Chrome"), Some(Lang::Zh));
        assert_eq!(title_lang("Inbox (3) - me@gmail.com - Gmail - Google Chrome"), None);
        assert_eq!(
            title_lang("Question about homework three | Piazza - Personal - Microsoft\u{200b} Edge"),
            Some(Lang::En)
        );
        assert_eq!(title_lang("关于作业三的问题 | Piazza — Mozilla Firefox Private Browsing"), Some(Lang::Zh));
    }

    #[test]
    fn latin_titles_with_three_words_are_en() {
        assert_eq!(title_lang("Question about homework three | Piazza - Google Chrome"), Some(Lang::En));
        assert_eq!(title_lang("Chat | General channel today | Microsoft Teams"), Some(Lang::En));
    }

    #[test]
    fn short_or_mixed_titles_are_undecided() {
        // Fewer than 3 Latin words.
        assert_eq!(title_lang("Inbox - Gmail - Google Chrome"), None);
        // 10%..30% CJK.
        assert_eq!(title_lang("Weekly sync notes 周报汇总"), None);
        assert_eq!(title_lang(""), None);
    }

    #[test]
    fn spoken_language_is_the_majority_script() {
        assert_eq!(spoken_lang("帮我跟 John 说 meeting 改到周五"), Some(Lang::Zh));
        assert_eq!(spoken_lang("tell John the meeting moved to Friday 好吗"), Some(Lang::En));
        assert_eq!(spoken_lang("123 ..."), None);
    }

    #[test]
    fn page_lang_falls_back_in_order() {
        assert_eq!(page_lang(Some(Lang::En), "中文的话", Lang::Zh), Lang::En);
        assert_eq!(page_lang(None, "中文的话", Lang::En), Lang::Zh);
        assert_eq!(page_lang(None, "", Lang::En), Lang::En);
    }
}
