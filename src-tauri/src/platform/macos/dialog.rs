//! Native close-confirmation dialog (stub: never shown; the caller hides).

use crate::settings::CloseChoice;
use vprompt_core::prompt::lang::Lang;

/// Stub: None ("cancelled"), so the caller hides the window.
pub fn ask_close(_lang: Lang) -> Option<(CloseChoice, bool)> {
    None
}
