//! Manual smoke tests (need a real session; run with `--ignored`).

use super::ax;

#[test]
#[ignore]
fn ax_reads_own_app_title() {
    let app = ax::app_element(std::process::id() as i32);
    // Without Accessibility permission the value is None; either way no panic.
    let _ = ax::focused_window(&app).and_then(|w| ax::string_attr(&w, "AXTitle"));
    let _ = ax::children(&app);
}
