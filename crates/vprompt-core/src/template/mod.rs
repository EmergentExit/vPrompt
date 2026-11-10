//! Per-app templates: which template the foreground window gets, and the
//! output language for non-agent templates. Pure logic; the window title and
//! process name are read by the app's platform layer and never leave the machine.

pub mod detect;
pub mod page_lang;
mod title;

pub use detect::{DetectedBy, Detection, TemplateRule, detect};
pub use page_lang::{page_lang, spoken_lang, title_lang};

/// Today's structured prompt for coding agents (s4 + context, refs, fidelity).
pub const AGENT: &str = "agent";
pub const EMAIL: &str = "email";
pub const PIAZZA: &str = "piazza";
pub const TEAMS: &str = "teams";
pub const LINKEDIN: &str = "linkedin";
/// No template output: clean only.
pub const PLAIN: &str = "plain";

/// Built-in template ids, in detection order (`plain` is the fallback).
pub const BUILTIN_IDS: [&str; 6] = [AGENT, EMAIL, PIAZZA, TEAMS, LINKEDIN, PLAIN];

pub fn is_builtin(id: &str) -> bool {
    BUILTIN_IDS.contains(&id)
}

/// Shape instructions of a built-in non-agent template (None for `agent`,
/// `plain` and unknown ids). Kept in separate prompt files.
pub fn builtin_instructions(id: &str) -> Option<&'static str> {
    match id {
        EMAIL => Some(include_str!("../prompt/tpl/email.md")),
        PIAZZA => Some(include_str!("../prompt/tpl/piazza.md")),
        TEAMS => Some(include_str!("../prompt/tpl/teams.md")),
        LINKEDIN => Some(include_str!("../prompt/tpl/linkedin.md")),
        _ => None,
    }
}
