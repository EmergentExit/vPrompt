//! Browser window titles split into page segments: the browser's own text
//! (its name, Edge's profile name, "and N more pages") is removed.

use std::sync::LazyLock;

use regex::Regex;

/// Browser names that end a title (a last segment starting with one is browser text,
/// e.g. "Mozilla Firefox Private Browsing").
const BROWSER_NAMES: &[&str] = &["Google Chrome", "Microsoft Edge", "Mozilla Firefox", "Brave", "Opera", "Arc"];
/// Longest Edge profile name we drop (characters).
const PROFILE_MAX_CHARS: usize = 24;

/// Edge's multi-tab tail on the active tab title: "and 12 more pages", "和另外 12 个页面".
static MORE_PAGES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*(and \d+ more pages?|和另外\s*\d+\s*个(标签)?页面?)\s*$").expect("valid regex")
});
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" [-\u{2014}\u{2013}|\u{00b7}] ").expect("valid regex"));

fn strip_zero_width(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{200e}' | '\u{feff}')).collect()
}

/// Page segments of a title, in order, without the browser's own text.
/// `drop_profile`: also drop Edge's profile segment (a short segment before
/// "Microsoft Edge"); without a profile that may drop a short page segment, so
/// site detection keeps it and only the page-language rules drop it.
pub(crate) fn page_segments(title: &str, drop_profile: bool) -> Vec<String> {
    let t = strip_zero_width(title);
    let mut segs: Vec<String> = SEPARATORS.split(&t).map(|s| s.trim().to_string()).collect();
    let last_is = |segs: &[String], name: &str| segs.last().is_some_and(|l| l.to_lowercase().starts_with(&name.to_lowercase()));
    if let Some(browser) = BROWSER_NAMES.iter().find(|b| segs.len() > 1 && last_is(&segs, b)) {
        segs.pop();
        // Edge: "<page> - <profile> - Microsoft Edge"; the profile is short and never the page.
        if drop_profile && *browser == "Microsoft Edge" && segs.len() > 1 {
            if segs.last().is_some_and(|p| p.chars().count() <= PROFILE_MAX_CHARS) {
                segs.pop();
            }
        }
    }
    for s in segs.iter_mut() {
        *s = MORE_PAGES.replace(s, "").trim().to_string();
    }
    segs.retain(|s| !s.is_empty());
    segs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_text_is_removed() {
        assert_eq!(
            page_segments("Inbox - Gmail and 12 more pages - Personal - Microsoft\u{200b} Edge", true),
            vec!["Inbox", "Gmail"]
        );
        assert_eq!(
            page_segments("Inbox - Gmail and 12 more pages - Personal - Microsoft\u{200b} Edge", false),
            vec!["Inbox", "Gmail", "Personal"]
        );
        assert_eq!(page_segments("收件箱 - Gmail 和另外 3 个页面 - 个人 - Microsoft Edge", true), vec!["收件箱", "Gmail"]);
        assert_eq!(page_segments("CS 101 Q&A | Piazza - Google Chrome", true), vec!["CS 101 Q&A", "Piazza"]);
        assert_eq!(page_segments("收件箱 - 邮件 — Mozilla Firefox Private Browsing", true), vec!["收件箱", "邮件"]);
        // A title that is only the browser name is kept as is.
        assert_eq!(page_segments("Google Chrome", true), vec!["Google Chrome"]);
    }
}
