//! Reply assistant: read the other side's latest chat message, analyse it, and
//! offer 3-4 replies (galgame-style choices). See
//! `docs/superpowers/specs/2026-11-11-reply-assistant-design.md`.

pub mod analysis;
pub mod conversation;
pub mod prompt;
pub mod quality;
pub mod run;
