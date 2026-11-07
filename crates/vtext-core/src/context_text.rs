//! Context text shared by prompt building and output checks.

/// Context excerpts that accompany an utterance. Model-quoted refs are verified against these.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptContext {
    pub agent_recent: String,
    pub terminal_tail: String,
    pub git_summary: String,
}
