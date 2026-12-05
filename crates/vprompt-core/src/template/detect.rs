//! Foreground window (process name + title) -> template id.

/// How the template was chosen (for the utterance log line; never the title).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedBy {
    Process,
    Title,
    Fallback,
    User,
}

impl DetectedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            DetectedBy::Process => "process",
            DetectedBy::Title => "title",
            DetectedBy::Fallback => "fallback",
            DetectedBy::User => "user",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub id: String,
    pub by: DetectedBy,
}

/// Match rules of a user template.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TemplateRule {
    pub id: String,
    /// Process names, with or without `.exe`, case-insensitive.
    pub processes: Vec<String>,
    /// Case-insensitive substrings of the window title.
    pub title_keywords: Vec<String>,
}

/// Coding agents and the terminals / editors they run in (lowercase, no `.exe`).
const AGENT_PROCESSES: &[&str] = &[
    "windowsterminal", "openconsole", "conhost", "cmd", "powershell", "pwsh",
    "code", "code - insiders", "cursor", "windsurf",
    // JetBrains IDEs (64-bit launchers) and Fleet.
    "idea64", "idea", "pycharm64", "pycharm", "webstorm64", "webstorm", "clion64", "clion",
    "goland64", "goland", "rider64", "rider", "rustrover64", "rustrover", "phpstorm64", "phpstorm",
    "rubymine64", "rubymine", "datagrip64", "datagrip", "dataspell64", "studio64", "fleet",
    // Other terminals: Git Bash, WezTerm, Alacritty, Warp, Tabby, Hyper.
    "mintty", "wezterm-gui", "alacritty", "warp", "tabby", "hyper",
    // Other editors / IDEs: Visual Studio, Zed, Sublime Text.
    "devenv", "zed", "sublime_text",
    // Claude desktop, Codex desktop.
    "claude", "codex",
];
/// User title keywords shorter than this would match almost any window.
pub const MIN_KEYWORD_CHARS: usize = 3;
const EMAIL_PROCESSES: &[&str] = &["outlook", "olk"];
const TEAMS_PROCESSES: &[&str] = &["ms-teams", "teams"];
const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "brave", "arc", "opera"];

/// macOS executable names, checked only on macOS and only after the shared
/// lists, so detection on other platforms is unchanged.
#[cfg(target_os = "macos")]
mod mac {
    /// Terminal.app, iTerm2, Electron-based VS Code, Ghostty, kitty, Xcode.
    pub const AGENT_PROCESSES: &[&str] = &["terminal", "iterm2", "electron", "ghostty", "kitty", "xcode"];
    pub const EMAIL_PROCESSES: &[&str] = &["microsoft outlook"];
    pub const TEAMS_PROCESSES: &[&str] = &["msteams", "microsoft teams"];
    pub const BROWSERS: &[&str] = &["google chrome", "microsoft edge", "brave browser", "safari"];
    /// Terminal.app, iTerm2, Warp (its bundle executable is "stable"), kitty,
    /// Ghostty. WezTerm, Alacritty, Hyper and Tabby already match the shared list.
    pub const TERMINALS: &[&str] = &["terminal", "iterm2", "stable", "kitty", "ghostty"];
}

/// Lowercase file name without directory and `.exe`.
fn norm_process(p: &str) -> String {
    let name = p.trim().rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    name.strip_suffix(".exe").map(str::to_string).unwrap_or(name)
}

/// `needle` occurs in `hay` as a whole word (ASCII letters/digits around it end the match).
fn has_word(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.to_lowercase(), needle.to_lowercase());
    let mut from = 0;
    while let Some(k) = hay[from..].find(&needle) {
        let at = from + k;
        let before = hay[..at].chars().next_back();
        let after = hay[at + needle.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
        if edge(before) && edge(after) {
            return true;
        }
        from = at + needle.len();
    }
    false
}

/// Site names a page segment can be (sites put their name in a segment of
/// their own, usually the last one: "Inbox - Gmail", "CS 101 | Piazza").
const SITE_SEGMENTS: &[(&str, &str)] = &[
    ("piazza", super::PIAZZA),
    ("linkedin", super::LINKEDIN),
    ("microsoft teams", super::TEAMS),
    ("gmail", super::EMAIL),
    ("outlook", super::EMAIL),
    ("mail", super::EMAIL),
    ("邮件", super::EMAIL),
];

/// Webmail brands whose site segment is "<brand> Mail" ("Yahoo Mail") or
/// "<brand>邮箱" with an optional version ("网易邮箱6.0版"), lowercase.
const MAIL_BRANDS: &[&str] = &["yahoo", "proton", "icloud", "zoho", "aol", "gmx", "yandex", "fastmail"];
const CN_MAIL_BRANDS: &[&str] = &["qq", "网易", "163", "126", "yeah", "新浪", "搜狐", "阿里", "腾讯企业", "企业"];

fn is_mail_brand_segment(key: &str) -> bool {
    if let Some(brand) = key.strip_suffix(" mail") {
        return MAIL_BRANDS.contains(&brand);
    }
    CN_MAIL_BRANDS.iter().any(|b| {
        key.strip_prefix(b).and_then(|r| r.strip_prefix("邮箱")).is_some_and(|rest| {
            rest.is_empty() || rest.trim_end_matches('版').chars().all(|c| c.is_ascii_digit() || c == '.')
        })
    })
}

/// A segment without a leading unread count: "(3) LinkedIn" -> "linkedin".
fn segment_key(seg: &str) -> String {
    let s = seg.trim();
    let s = match s.strip_prefix('(').and_then(|r| r.split_once(')')) {
        Some((n, rest)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '+') => rest.trim(),
        _ => s,
    };
    s.to_lowercase()
}

/// Built-in title rules for browsers. A site-name segment decides, last segment
/// first; otherwise Piazza / LinkedIn / Microsoft Teams anywhere in the title.
/// Mail words only count as a whole segment ("Mail merge tutorial" is not mail).
fn builtin_title(title: &str) -> Option<&'static str> {
    let segs = super::title::page_segments(title, false);
    let keys: Vec<String> = segs.iter().map(|s| segment_key(s)).collect();
    // 1. An explicit site segment, last first.
    for key in keys.iter().rev() {
        if let Some((_, id)) = SITE_SEGMENTS.iter().find(|(name, _)| name == key) {
            return Some(id);
        }
    }
    // 2. A webmail brand as the site (last) segment: "LinkedIn invitation - Yahoo Mail".
    if keys.last().is_some_and(|k| is_mail_brand_segment(k)) {
        return Some(super::EMAIL);
    }
    // 3. Piazza / LinkedIn / Microsoft Teams anywhere: "Yahoo Mail | LinkedIn Help".
    let page = segs.join(" - ");
    let named = [("Piazza", super::PIAZZA), ("LinkedIn", super::LINKEDIN), ("Microsoft Teams", super::TEAMS)]
        .into_iter()
        .find(|(w, _)| has_word(&page, w))
        .map(|(_, id)| id);
    // 4. A webmail brand in another segment: "QQ邮箱 - 收件箱".
    named.or_else(|| keys.iter().any(|k| is_mail_brand_segment(k)).then_some(super::EMAIL))
}

fn user_match(r: &TemplateRule, process: &str, title_lc: &str) -> bool {
    r.processes.iter().map(|p| norm_process(p)).any(|p| !p.is_empty() && p == process)
        || r
            .title_keywords
            .iter()
            .map(|k| k.trim().to_lowercase())
            .any(|k| k.chars().count() >= MIN_KEYWORD_CHARS && title_lc.contains(&k))
}

/// User templates first (first match wins), then the built-ins, then `plain`.
pub fn detect(process: &str, title: &str, user: &[TemplateRule]) -> Detection {
    let p = norm_process(process);
    let title_lc = title.to_lowercase();
    if let Some(r) = user.iter().find(|r| user_match(r, &p, &title_lc)) {
        return Detection { id: r.id.clone(), by: DetectedBy::User };
    }
    let found = |id: &str, by| Detection { id: id.to_string(), by };
    if AGENT_PROCESSES.contains(&p.as_str()) {
        return found(super::AGENT, DetectedBy::Process);
    }
    if EMAIL_PROCESSES.contains(&p.as_str()) {
        return found(super::EMAIL, DetectedBy::Process);
    }
    if TEAMS_PROCESSES.contains(&p.as_str()) {
        return found(super::TEAMS, DetectedBy::Process);
    }
    if BROWSERS.contains(&p.as_str()) {
        if let Some(id) = builtin_title(title) {
            return found(id, DetectedBy::Title);
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(d) = detect_mac(&p, title) {
        return d;
    }
    found(super::PLAIN, DetectedBy::Fallback)
}

/// The macOS-only names, in the same order as the shared lists.
#[cfg(target_os = "macos")]
fn detect_mac(p: &str, title: &str) -> Option<Detection> {
    let found = |id: &str, by| Some(Detection { id: id.to_string(), by });
    if mac::AGENT_PROCESSES.contains(&p) {
        return found(super::AGENT, DetectedBy::Process);
    }
    if mac::EMAIL_PROCESSES.contains(&p) {
        return found(super::EMAIL, DetectedBy::Process);
    }
    if mac::TEAMS_PROCESSES.contains(&p) {
        return found(super::TEAMS, DetectedBy::Process);
    }
    if mac::BROWSERS.contains(&p) {
        return builtin_title(title).and_then(|id| found(id, DetectedBy::Title));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(process: &str, title: &str) -> (String, DetectedBy) {
        let r = detect(process, title, &[]);
        (r.id, r.by)
    }

    #[test]
    fn coding_tools_are_agent_by_process() {
        for p in [
            "WindowsTerminal.exe",
            "conhost.exe",
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "Code.exe",
            "Code - Insiders.exe",
            "Cursor.exe",
            "Windsurf.exe",
            "idea64.exe",
            "pycharm64.exe",
            "rustrover64.exe",
            "webstorm64.exe",
            "claude.exe",
            "Codex.exe",
            "mintty.exe",
            "wezterm-gui.exe",
            "alacritty.exe",
            "warp.exe",
            "tabby.exe",
            "Hyper.exe",
            "devenv.exe",
            "zed.exe",
            "sublime_text.exe",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal\WindowsTerminal.exe",
        ] {
            assert_eq!(d(p, "anything"), ("agent".into(), DetectedBy::Process), "{p}");
        }
    }

    #[test]
    fn native_mail_and_teams_by_process() {
        assert_eq!(d("OUTLOOK.EXE", "Inbox"), ("email".into(), DetectedBy::Process));
        assert_eq!(d("olk.exe", ""), ("email".into(), DetectedBy::Process));
        assert_eq!(d("ms-teams.exe", "Chat"), ("teams".into(), DetectedBy::Process));
        assert_eq!(d("Teams.exe", ""), ("teams".into(), DetectedBy::Process));
    }

    #[test]
    fn browsers_use_the_title() {
        let cases = [
            ("chrome.exe", "Inbox (3) - me@gmail.com - Gmail - Google Chrome", "email"),
            ("msedge.exe", "Mail - Jane Doe - Outlook - Personal - Microsoft\u{200b} Edge", "email"),
            ("firefox.exe", "收件箱 - 邮件 — Mozilla Firefox", "email"),
            ("brave.exe", "Inbox - Mail - Brave", "email"),
            ("chrome.exe", "CS 101 Q&A | Piazza - Google Chrome", "piazza"),
            ("msedge.exe", "Chat | General | Microsoft Teams - Microsoft Edge", "teams"),
            ("Arc.exe", "(2) Feed | LinkedIn", "linkedin"),
            ("opera.exe", "Messaging | LinkedIn - Opera", "linkedin"),
        ];
        for (p, t, id) in cases {
            assert_eq!(d(p, t), (id.into(), DetectedBy::Title), "{p} {t}");
        }
    }

    #[test]
    fn site_segment_wins_over_mail_words_in_the_page_title() {
        let cases = [
            ("chrome.exe", "HW3: mail server question | Piazza - Google Chrome", "piazza"),
            ("msedge.exe", "Reply to the Gmail outage post | LinkedIn - Personal - Microsoft\u{200b} Edge", "linkedin"),
            ("chrome.exe", "Outlook calendar sync help | General | Microsoft Teams - Google Chrome", "teams"),
            // Edge multi-tab and Chinese UI tails.
            ("msedge.exe", "Inbox - me@gmail.com - Gmail and 12 more pages - Personal - Microsoft\u{200b} Edge", "email"),
            ("msedge.exe", "收件箱 - Gmail 和另外 3 个页面 - 个人 - Microsoft\u{200b} Edge", "email"),
            ("firefox.exe", "(3) Feed | LinkedIn — Mozilla Firefox Private Browsing", "linkedin"),
        ];
        for (p, t, id) in cases {
            assert_eq!(d(p, t), (id.into(), DetectedBy::Title), "{p} {t}");
        }
        // A mail word inside a page title is not the mail site.
        assert_eq!(d("chrome.exe", "Mail merge in Word tutorial - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "Gmail API quotas explained - Google Chrome").0, "plain");
    }

    #[test]
    fn named_webmail_sites_are_email() {
        // The spec's "title contains Mail / 邮件": webmail whose site segment is
        // "<brand> Mail" or a Chinese "<brand>邮箱".
        let cases = [
            ("chrome.exe", "(3 unread) - me@yahoo.com - Yahoo Mail - Google Chrome"),
            ("chrome.exe", "Inbox | me@proton.me | Proton Mail - Google Chrome"),
            ("msedge.exe", "iCloud Mail - Personal - Microsoft\u{200b} Edge"),
            ("msedge.exe", "收件箱 - 网易邮箱 - 个人 - Microsoft\u{200b} Edge"),
            ("msedge.exe", "网易邮箱6.0版 - 个人 - Microsoft\u{200b} Edge"),
            ("chrome.exe", "QQ邮箱 - 收件箱 - Google Chrome"),
            ("firefox.exe", "163邮箱 — Mozilla Firefox"),
        ];
        for (p, t) in cases {
            assert_eq!(d(p, t), ("email".into(), DetectedBy::Title), "{p} {t}");
        }
        // Not a mail site: an article title that merely mentions mail / 邮箱.
        assert_eq!(d("chrome.exe", "How to send mail from Python - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "怎么修改绑定的邮箱 - 知乎 - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "QQ音乐 - 千万正版音乐海量无损曲库 - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "AAPL stock price - Yahoo Finance - Google Chrome").0, "plain");
        // An explicit site wins over a mail brand elsewhere in the title...
        assert_eq!(d("chrome.exe", "Yahoo Mail | LinkedIn Help - Google Chrome").0, "linkedin");
        assert_eq!(d("chrome.exe", "Yahoo Mail tips | Piazza - Google Chrome").0, "piazza");
        // ...but a mail brand as the site (last) segment is mail, whatever the subject says.
        assert_eq!(d("chrome.exe", "LinkedIn invitation - me@yahoo.com - Yahoo Mail - Google Chrome").0, "email");
    }

    #[test]
    fn mail_must_be_a_word_and_other_titles_fall_back() {
        // "email" inside another word is not the Mail app.
        assert_eq!(d("chrome.exe", "How to write an email - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "Rust docs - Google Chrome"), ("plain".into(), DetectedBy::Fallback));
        // Title rules only apply to browsers.
        assert_eq!(d("notepad.exe", "LinkedIn notes.txt - Notepad"), ("plain".into(), DetectedBy::Fallback));
        assert_eq!(d("", ""), ("plain".into(), DetectedBy::Fallback));
    }

    /// Mac executable names must not change detection elsewhere (Windows shape).
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn mac_only_names_stay_plain_elsewhere() {
        for p in ["electron.exe", "kitty.exe", "terminal.exe", "iterm2.exe", "ghostty.exe", "xcode.exe"] {
            assert_eq!(d(p, "x"), ("plain".into(), DetectedBy::Fallback), "{p}");
        }
        assert_eq!(d("msteams.exe", "x").0, "plain");
        assert_eq!(d("safari.exe", "CS 101 Q&A | Piazza").0, "plain");
    }

    /// Runs on every platform: the shared lists are exactly the Windows ones.
    #[test]
    fn shared_lists_have_no_mac_only_names() {
        for n in ["terminal", "iterm2", "electron", "ghostty", "kitty", "xcode"] {
            assert!(!AGENT_PROCESSES.contains(&n), "{n}");
        }
        assert_eq!(EMAIL_PROCESSES, &["outlook", "olk"]);
        assert_eq!(TEAMS_PROCESSES, &["ms-teams", "teams"]);
        assert_eq!(BROWSERS, &["chrome", "msedge", "firefox", "brave", "arc", "opera"]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn mac_process_names_detect() {
        for p in ["Terminal", "iTerm2", "Code", "Cursor"] {
            assert_eq!(d(p, "x"), ("agent".into(), DetectedBy::Process), "{p}");
        }
        assert_eq!(d("Microsoft Outlook", "x").0, "email");
        assert_eq!(d("MSTeams", "x").0, "teams");
        assert_eq!(d("Microsoft Teams", "x").0, "teams");
        assert_eq!(d("TextEdit", "x").0, "plain");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn mac_browser_titles_without_suffix() {
        let cases = [
            ("Google Chrome", "Inbox (3) - me@gmail.com - Gmail", "email"),
            ("Safari", "CS 101 Q&A | Piazza", "piazza"),
            ("Arc", "(2) Feed | LinkedIn", "linkedin"),
            ("Microsoft Edge", "Chat | General | Microsoft Teams", "teams"),
            ("Safari", "Mail merge tutorial", "plain"),
        ];
        for (p, t, id) in cases {
            assert_eq!(d(p, t).0, id, "{p} {t}");
        }
    }

    #[test]
    fn user_templates_match_first() {
        let user = vec![
            TemplateRule { id: "u-slack".into(), processes: vec!["Slack".into()], title_keywords: vec![] },
            TemplateRule {
                id: "u-jira".into(),
                processes: vec![],
                title_keywords: vec!["  ".into(), "jira".into()],
            },
            TemplateRule { id: "u-code".into(), processes: vec!["code.exe".into()], title_keywords: vec![] },
        ];
        let r = detect("slack.exe", "general", &user);
        assert_eq!((r.id.as_str(), r.by), ("u-slack", DetectedBy::User));
        // Title keywords apply to any window, case-insensitive.
        let r = detect("chrome.exe", "PROJ-1 - JIRA - Google Chrome", &user);
        assert_eq!((r.id.as_str(), r.by), ("u-jira", DetectedBy::User));
        // A user rule beats a built-in.
        assert_eq!(detect("Code.exe", "x", &user).id, "u-code");
        // Blank keywords never match everything.
        assert_eq!(detect("notepad.exe", "x", &user[1..2]).id, "plain");
        // Keywords shorter than 3 characters are ignored (they would match almost any window).
        let short = vec![TemplateRule { id: "u-s".into(), processes: vec![], title_keywords: vec!["ab".into(), "邮".into()] }];
        assert_eq!(detect("chrome.exe", "about lab - 邮件 - Google Chrome", &short).id, "email");
        let ok = vec![TemplateRule { id: "u-s".into(), processes: vec![], title_keywords: vec!["周报会".into()] }];
        assert_eq!(detect("notepad.exe", "本周周报会议", &ok).id, "u-s");
    }
}


/// Terminals: their "text field" is a shell, so vPrompt never types into them on
/// its own. Editors (VS Code, JetBrains, Zed, Sublime) and Claude/Codex desktop
/// are not in this list even though `AGENT_PROCESSES` holds them.
const TERMINALS: &[&str] = &[
    "windowsterminal", "wt", "openconsole", "conhost", "cmd", "powershell", "pwsh",
    "mintty", "wezterm-gui", "alacritty", "warp", "tabby", "hyper",
];

/// True when `process` is a terminal program.
pub fn is_terminal_process(process: &str) -> bool {
    let p = norm_process(process);
    #[cfg(target_os = "macos")]
    if mac::TERMINALS.contains(&p.as_str()) {
        return true;
    }
    TERMINALS.contains(&p.as_str())
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    #[test]
    fn terminals_are_not_editors() {
        for p in ["WindowsTerminal.exe", "wt.exe", "pwsh", "cmd.exe", "mintty", "wezterm-gui.exe"] {
            assert!(is_terminal_process(p), "{p}");
        }
        for p in ["Code.exe", "pycharm64.exe", "sublime_text.exe", "WINWORD.EXE", "ms-teams.exe"] {
            assert!(!is_terminal_process(p), "{p}");
        }
    }

    /// macOS: the bundle executable names `process_name` reports (Warp's is
    /// "stable"); only whole names match, so no other app is caught.
    #[test]
    #[cfg(target_os = "macos")]
    fn mac_terminals_by_executable_name() {
        for p in ["Terminal", "iTerm2", "stable", "Warp", "wezterm-gui", "alacritty", "kitty", "ghostty", "Hyper", "Tabby"] {
            assert!(is_terminal_process(p), "{p}");
        }
        for p in [
            "TextEdit", "Notes", "Safari", "Google Chrome", "WeChat", "MSTeams", "Microsoft Word", "Pages",
            "Code", "Electron", "Cursor", "Xcode", "Claude",
            "Terminal Helper", "terminal-notifier", "TerminalServer", "iTerm2 Helper", "Kitty Manager", "stable-diffusion",
        ] {
            assert!(!is_terminal_process(p), "{p}");
        }
    }
}
