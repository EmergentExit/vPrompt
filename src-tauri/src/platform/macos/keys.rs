//! Synthetic keyboard input (stub: never sends any event).

use crate::platform::Keys;

pub struct MacKeys;

impl Keys for MacKeys {
    /// Stub: returns immediately without waiting or releasing anything.
    fn release_modifiers(&self, _max: std::time::Duration) {}
    /// Stub: sends nothing.
    fn send_copy(&self) {}
}
