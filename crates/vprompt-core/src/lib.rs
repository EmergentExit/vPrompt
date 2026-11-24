//! vPrompt core library.

pub mod check;
pub mod context_text;
pub mod client;
pub mod context;
pub mod edit;
pub mod hook_install;
pub mod paths;
pub mod pipeline;
pub mod prompt;
pub mod redact;
pub mod refs;
pub mod reply;
pub mod template;
pub mod text;
pub use context_text::PromptContext;
