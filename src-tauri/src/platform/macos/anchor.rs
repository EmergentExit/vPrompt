//! The caret and field probe for macOS (Accessibility API) follows in its own
//! change once the Windows behaviour is settled; until then the overlay keeps
//! its current placement.

use crate::platform::{Anchor, InputAnchor};

pub struct MacAnchor;

impl InputAnchor for MacAnchor {
    fn anchor(&self) -> Option<Anchor> {
        None
    }
}
