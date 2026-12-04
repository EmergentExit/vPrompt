//! The AX-based text field probe follows in its own change; until then nothing
//! is inserted or replaced on macOS.

use crate::platform::{FieldText, TextField, WindowHandle};

pub struct MacTextField;

impl TextField for MacTextField {
    fn read(&self, _h: WindowHandle) -> Option<FieldText> {
        None
    }

    fn selection(&self, _h: WindowHandle) -> Option<(usize, usize)> {
        None
    }

    fn select(&self, _h: WindowHandle, _start: usize, _end: usize) -> bool {
        false
    }

    fn delete_range(&self, _h: WindowHandle, _start: usize, _end: usize) -> bool {
        false
    }
}
