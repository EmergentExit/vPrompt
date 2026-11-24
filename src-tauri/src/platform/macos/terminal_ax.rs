//! Terminal text through the Accessibility API (stub: never reads anything).

use crate::platform::TerminalReader;

pub struct MacTerminalReader;

impl TerminalReader for MacTerminalReader {
    fn foreground_terminal_text(&self, _max_lines: usize) -> Option<String> {
        None
    }
}
