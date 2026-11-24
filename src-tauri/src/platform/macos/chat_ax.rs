//! Chat conversation through the Accessibility API (stub: never reads anything).

use crate::platform::{ChatReader, WindowHandle};

pub struct MacChatReader;

impl ChatReader for MacChatReader {
    fn read_chat(&self, _h: WindowHandle) -> Option<vprompt_core::reply::conversation::ChatSnapshot> {
        None
    }
}
