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
    // Claude desktop, Codex desktop.
    "claude", "codex",
];
const EMAIL_PROCESSES: &[&str] = &["outlook", "olk"];
const TEAMS_PROCESSES: &[&str] = &["ms-teams", "teams"];
const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "brave", "arc", "opera"];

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

/// Built-in title rules for browsers, in table order.
fn builtin_title(title: &str) -> Option<&'static str> {
    if ["Gmail", "Outlook", "Mail"].iter().any(|w| has_word(title, w)) || title.contains("邮件") {
        return Some(super::EMAIL);
    }
    if has_word(title, "Piazza") {
        return Some(super::PIAZZA);
    }
    if has_word(title, "Microsoft Teams") {
        return Some(super::TEAMS);
    }
    if has_word(title, "LinkedIn") {
        return Some(super::LINKEDIN);
    }
    None
}

fn user_match(r: &TemplateRule, process: &str, title_lc: &str) -> bool {
    r.processes.iter().map(|p| norm_process(p)).any(|p| !p.is_empty() && p == process)
        || r
            .title_keywords
            .iter()
            .map(|k| k.trim().to_lowercase())
            .any(|k| !k.is_empty() && title_lc.contains(&k))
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
    found(super::PLAIN, DetectedBy::Fallback)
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
    fn mail_must_be_a_word_and_other_titles_fall_back() {
        // "email" inside another word is not the Mail app.
        assert_eq!(d("chrome.exe", "How to write an email - Google Chrome").0, "plain");
        assert_eq!(d("chrome.exe", "Rust docs - Google Chrome"), ("plain".into(), DetectedBy::Fallback));
        // Title rules only apply to browsers.
        assert_eq!(d("notepad.exe", "LinkedIn notes.txt - Notepad"), ("plain".into(), DetectedBy::Fallback));
        assert_eq!(d("", ""), ("plain".into(), DetectedBy::Fallback));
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
    }
}
