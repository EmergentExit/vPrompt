//! Synthetic keyboard input: Cmd+C for the selection fallback and releasing
//! modifiers the hotkey left down. Needs Accessibility; without it nothing is posted.

use std::time::Duration;

use super::focus::{MacSys, RealSys, cg};
use crate::platform::Keys;

/// (flag, keycode): Command 55, Control 59, Option 58, Shift 56.
const MODIFIER_KEYS: [(u64, u16); 4] =
    [(cg::FLAG_COMMAND, 55), (cg::FLAG_CONTROL, 59), (cg::FLAG_ALTERNATE, 58), (cg::FLAG_SHIFT, 56)];
/// kVK_ANSI_C
const KEY_C: u16 = 8;
const POLL: Duration = Duration::from_millis(10);

/// Keycodes of the modifiers set in `flags`.
fn held_modifier_keys(flags: u64) -> Vec<u16> {
    MODIFIER_KEYS.iter().filter(|(f, _)| flags & f != 0).map(|(_, k)| *k).collect()
}

/// Waits (polling) up to `max` for all modifiers to be up; then posts a key-up
/// for each one still down.
fn release_with(sys: &dyn MacSys, max: Duration, flags: &dyn Fn() -> u64, post_up: &dyn Fn(&[u16])) {
    let mut waited = Duration::ZERO;
    while flags() & cg::MODIFIER_MASK != 0 && waited < max {
        sys.sleep(POLL);
        waited += POLL;
    }
    let held = held_modifier_keys(flags());
    if !held.is_empty() && sys.ax_trusted() {
        post_up(&held);
    }
}

fn send_copy_with(sys: &dyn MacSys) {
    if sys.ax_trusted() {
        sys.post_cmd_key(KEY_C);
    }
}

pub struct MacKeys;

impl Keys for MacKeys {
    fn release_modifiers(&self, max: Duration) {
        release_with(&RealSys, max, &cg::modifier_flags, &|keys: &[u16]| {
            let ups: Vec<(u16, bool, u64)> = keys.iter().map(|k| (*k, false, 0)).collect();
            cg::post_keys(&ups);
        });
    }
    /// Cmd+C into the frontmost app.
    fn send_copy(&self) {
        send_copy_with(&RealSys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::macos::focus::cg::{FLAG_ALTERNATE, FLAG_COMMAND, FLAG_CONTROL, FLAG_SHIFT};
    use crate::platform::macos::focus::tests::FakeSys;
    use std::cell::RefCell;

    #[test]
    fn held_flags_map_to_modifier_keycodes() {
        assert!(held_modifier_keys(0).is_empty());
        assert_eq!(held_modifier_keys(FLAG_COMMAND), vec![55]);
        let all = FLAG_COMMAND | FLAG_CONTROL | FLAG_ALTERNATE | FLAG_SHIFT;
        assert_eq!(held_modifier_keys(all), vec![55, 59, 58, 56]);
        // Non-modifier bits (caps lock 0x10000, numeric pad) are ignored.
        assert!(held_modifier_keys(0x0001_0000 | 0x0020_0000).is_empty());
    }

    #[test]
    fn release_waits_then_releases_still_held() {
        // Released within the wait: nothing posted.
        let sys = FakeSys::new();
        let posted = RefCell::new(vec![]);
        let flags = || if sys.clock.get() < Duration::from_millis(50) { FLAG_SHIFT } else { 0 };
        release_with(&sys, Duration::from_millis(200), &flags, &|k: &[u16]| posted.borrow_mut().extend_from_slice(k));
        assert!(posted.borrow().is_empty());
        assert!(sys.clock.get() < Duration::from_millis(200));

        // Still held after the wait: key-up for exactly those keys.
        let sys = FakeSys::new();
        let flags = || FLAG_CONTROL | FLAG_SHIFT;
        release_with(&sys, Duration::from_millis(200), &flags, &|k: &[u16]| posted.borrow_mut().extend_from_slice(k));
        assert_eq!(*posted.borrow(), vec![59, 56]);
        assert!(sys.clock.get() >= Duration::from_millis(200));

        // Without Accessibility nothing is posted.
        posted.borrow_mut().clear();
        let sys = FakeSys { trusted: false, ..FakeSys::new() };
        release_with(&sys, Duration::ZERO, &flags, &|k: &[u16]| posted.borrow_mut().extend_from_slice(k));
        assert!(posted.borrow().is_empty());
    }

    #[test]
    fn copy_posts_cmd_c_only_with_permission() {
        let sys = FakeSys::new();
        send_copy_with(&sys);
        assert_eq!(*sys.posted.borrow(), vec![8]);
        let sys = FakeSys { trusted: false, ..FakeSys::new() };
        send_copy_with(&sys);
        assert!(sys.posted.borrow().is_empty());
    }
}
