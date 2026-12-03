# Caret-Anchored Overlay and Insert-First Dictation — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put the overlay next to the caret / input box (or where the user last dragged it), and type the structured dictation result straight into the field, with the overlay offering only the clean version and other structures.

**Architecture:** A pure placement module decides the overlay's position from an anchor (caret or field), a remembered drag position and the monitor work area. Two new platform traits supply it (`InputAnchor`: where the caret is; `TextField`: read/select/delete in the focused field, UI Automation on Windows). The dictation flow gains an `Inserted` state: the primary version is pasted once the result is done, and choosing another version re-selects that span and pastes over it.

**Tech Stack:** Rust (Tauri 2, windows 0.62 UI Automation), React/TypeScript.

**Spec:** `docs/superpowers/specs/2026-12-04-caret-overlay-insert-first-design.md`

## Global Constraints

- Windows behaviour only in this plan. macOS gets `None`-returning stubs so it still builds and behaves as today (spec: "Build order").
- No new crates.
- Code comments in English; user-facing strings in both zh and en (`src/i18n.ts`).
- Exact values from the spec: caret/field gap 8 px; a field is a usable anchor only below 70 % of the work area; field text over 200 000 chars counts as unreadable; drag polls every 100 ms and saves after 3 polls without movement.
- Terminals (list in Task 5) never get insertion or replacement; they keep the two-version overlay.
- TDD: every step's test is written and watched failing before its code. `cargo test --workspace` green before every commit.
- Commit messages: no `Co-Authored-By` or other agent attribution.

## Review Focus

1. **Stale caret rect.** An app that reports a caret but does not move it when the user clicks elsewhere → the overlay lands in the wrong place. Expected: clamped to the monitor, never off-screen, no panic.
2. **Huge documents.** Reading a whole Word document on every replace → slow. Expected: fields over 200 000 chars fall back to the two-version overlay instead of a slow read.
3. **Mixed DPI, several monitors.** Anchor rects and window sizes are physical px while the work area's monitor depends on the caret. Expected: the overlay stays fully inside the caret's monitor.
4. **The user edits between insertion and picking.** Expected: a replacement only happens on an unambiguous match; otherwise the text is copied and the overlay says so.
5. **Focus moved after release.** The user switches windows while the model is working. Expected: nothing is typed into another window; the overlay shows both versions.

---

### Task 1: Placement maths

**Files:**
- Modify: `src-tauri/src/platform/mod.rs` (new types and pure functions + `#[cfg(test)] mod tests`)
- Modify: `src-tauri/src/overlay.rs:334-345` (`bottom_center` stays; placement uses the new types)

**Interfaces:**
- Produces:
  - `pub struct ScreenRect { pub x: i32, pub y: i32, pub w: u32, pub h: u32 }` with `pub fn contains(&self, x: i32, y: i32) -> bool` (half-open: x in [x, x+w), y in [y, y+h)) and `pub fn area(&self) -> u64`.
  - `pub enum Anchor { Caret { x: i32, y: i32, h: u32 }, Field(ScreenRect) }` — both in physical screen px; `Caret.y` is the caret's top, `h` its line height.
  - `pub const ANCHOR_GAP: i32 = 8;`
  - `pub fn field_is_useful(field: ScreenRect, work: ScreenRect) -> bool` — area below 70 % of `work`'s and both sides below `work`'s.
  - `pub fn anchor_position(anchor: Anchor, win: (u32, u32), work: ScreenRect, gap: i32) -> (i32, i32)` — below the anchor when `win.1 + gap` fits between the anchor's bottom and `work`'s bottom, else above it; left edge at the anchor's left clamped to `[work.x + gap, work.x + work.w - win.0 - gap]` (a window wider than the work area starts at `work.x`).
  - `pub fn pos_on_screens(pos: (i32, i32), screens: &[ScreenRect]) -> bool` — the top-left corner is inside one.

- [ ] **Step 1: Write the failing tests** in `src-tauri/src/platform/mod.rs`

```rust
#[cfg(test)]
mod placement_tests {
    use super::*;
    const WORK: ScreenRect = ScreenRect { x: 0, y: 0, w: 1920, h: 1040 };
    const WIN: (u32, u32) = (640, 300);

    #[test]
    fn caret_mid_screen_sits_below_it() {
        assert_eq!(anchor_position(Anchor::Caret { x: 900, y: 400, h: 20 }, WIN, WORK, ANCHOR_GAP), (900, 428));
    }

    #[test]
    fn caret_with_no_room_below_goes_above() {
        assert_eq!(anchor_position(Anchor::Caret { x: 900, y: 900, h: 20 }, WIN, WORK, ANCHOR_GAP), (900, 592));
    }

    #[test]
    fn caret_near_the_right_edge_is_clamped_inside() {
        let (x, _) = anchor_position(Anchor::Caret { x: 1900, y: 100, h: 20 }, WIN, WORK, ANCHOR_GAP);
        assert_eq!(x, 1920 - 640 - 8);
    }

    #[test]
    fn a_field_anchors_below_its_bottom_edge() {
        let field = ScreenRect { x: 100, y: 700, w: 800, h: 200 };
        assert_eq!(anchor_position(Anchor::Field(field), WIN, WORK, ANCHOR_GAP), (100, 908));
    }

    #[test]
    fn a_field_with_no_room_below_goes_above_it() {
        let field = ScreenRect { x: 100, y: 10, w: 800, h: 1020 };
        assert_eq!(anchor_position(Anchor::Field(field), WIN, WORK, ANCHOR_GAP), (100, 0));
    }

    #[test]
    fn a_window_wider_than_the_screen_starts_at_its_left_edge() {
        let (x, _) = anchor_position(Anchor::Caret { x: 50, y: 100, h: 20 }, (3000, 300), WORK, ANCHOR_GAP);
        assert_eq!(x, 0);
    }

    #[test]
    fn a_screen_filling_field_is_not_an_anchor() {
        assert!(!field_is_useful(ScreenRect { x: 0, y: 0, w: 1920, h: 1040 }, WORK));
        assert!(field_is_useful(ScreenRect { x: 100, y: 700, w: 800, h: 200 }, WORK));
    }

    #[test]
    fn a_remembered_position_outside_every_screen_is_refused() {
        let screens = [ScreenRect { x: -1920, y: 0, w: 1920, h: 1080 }, ScreenRect { x: 0, y: 0, w: 1920, h: 1080 }];
        assert!(pos_on_screens((-1500, 300), &screens));
        assert!(pos_on_screens((1919, 1079), &screens));
        assert!(!pos_on_screens((1920, 100), &screens));
        assert!(!pos_on_screens((100, -1), &screens));
    }
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p vprompt --lib placement_tests`
Expected: compile errors — `ScreenRect`, `Anchor`, `ANCHOR_GAP`, `anchor_position`, `field_is_useful`, `pos_on_screens` not found.

- [ ] **Step 3: Implement the types and functions** in `src-tauri/src/platform/mod.rs` (above the `Platform` struct): the clamping rule is `x.clamp(work.x + gap, (work.x + work.w as i32 - win.0 as i32 - gap).max(work.x))`; "room below" is `anchor_bottom + gap + win.1 as i32 <= work.y + work.h as i32`, and above places the window's bottom at `anchor_top - gap`.

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p vprompt --lib placement_tests`
Expected: `8 passed`.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/platform/mod.rs
git commit -m "feat(overlay): placement maths for caret and field anchors"
```

---

### Task 2: Remembered position and dragging

**Files:**
- Modify: `src-tauri/src/settings.rs` (`Settings`, helpers, tests)
- Modify: `src-tauri/src/app.rs` (commands near `choose`, `src-tauri/src/overlay.rs` if the watcher lives there)
- Modify: `src-tauri/src/lib.rs:67` (register the two commands)
- Modify: `src/ipc.ts`, `src/overlay/Overlay.tsx` (grip + `beginOverlayDrag`)

**Interfaces:**
- Produces:
  - `Settings.overlay_pos: Option<(i32, i32)>` and `Settings.reply_overlay_pos: Option<(i32, i32)>`, both `#[serde(default)]`.
  - `pub enum OverlayKind { Dictation, Reply }` in `overlay.rs`, with `pub fn slot(&mut self, kind: OverlayKind) -> &mut Option<(i32, i32)>` on `Settings`.
  - `pub async fn save_overlay_pos(state: tauri::State<'_, AppState>, kind: String, x: i32, y: i32) -> Result<(), String>` — `"dictation"`/`"reply"`; writes `settings_path` and keeps the in-memory copy; errors are logged, not surfaced.
  - `pub async fn begin_overlay_drag(app: tauri::AppHandle) -> Result<(), String>` — `start_dragging()` on the caller window, then a `std::thread` polling `outer_position()` every 100 ms until 3 polls unchanged, then `save_overlay_pos`.
  - `pub fn drag_step(last: Option<(i32, i32)>, cur: (i32, i32), still: u32) -> (u32, bool)` in `overlay.rs` — new `still` count and whether to save (true when `cur == last` and `still + 1 >= 3`).

- [ ] **Step 1: Write the failing tests**

In `src-tauri/src/settings.rs`:

```rust
#[test]
fn old_settings_without_overlay_positions_still_load() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("settings.json");
    std::fs::write(&p, r#"{"mode":"local","hotkey":"Ctrl+Shift+Space"}"#).unwrap();
    let s = Settings::load_from(&p).unwrap();
    assert_eq!(s.overlay_pos, None);
    assert_eq!(s.reply_overlay_pos, None);
}

#[test]
fn set_overlay_pos_only_touches_its_own_slot() {
    let mut s = Settings::default();
    s.set_overlay_pos(OverlayKind::Reply, Some((10, 20)));
    assert_eq!(s.reply_overlay_pos, Some((10, 20)));
    assert_eq!(s.overlay_pos, None);
}
```

In `src-tauri/src/overlay.rs`:

```rust
#[test]
fn a_drag_saves_after_three_still_polls() {
    assert_eq!(drag_step(Some((10, 20)), (30, 40), 0), (0, false));
    assert_eq!(drag_step(Some((30, 40)), (30, 40), 0), (1, false));
    assert_eq!(drag_step(Some((30, 40)), (30, 40), 1), (2, false));
    assert_eq!(drag_step(Some((30, 40)), (30, 40), 2), (3, true));
    assert_eq!(drag_step(Some((30, 40)), (30, 41), 2), (0, false));
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p vprompt --lib overlay_pos -- --nocapture; cargo test -p vprompt --lib a_drag_saves`
Expected: compile errors (`overlay_pos` field, `OverlayKind`, `set_overlay_pos`, `drag_step` missing).

- [ ] **Step 3: Implement**

Settings fields with `#[serde(default)]`, `set_overlay_pos`, `OverlayKind`, `drag_step`; the two commands and their registration. In `Overlay.tsx` render `<div className="ov-grip" onPointerDown={() => api.beginOverlayDrag()} />` filling the free space of `.ov-top` (after the agent icon, before the template selector), and add `.ov-grip { flex: 1; height: 18px; cursor: grab; -webkit-app-region: no-drag; }` to `styles.css`. `api.beginOverlayDrag = () => invoke<null>("begin_overlay_drag")` and `api.saveOverlayPos = (kind, x, y) => invoke<null>("save_overlay_pos", { kind, x, y })` in `ipc.ts`.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo test -p vprompt --lib overlay_pos; cargo test -p vprompt --lib a_drag_saves`
Expected: `2 passed` and `1 passed`. Then `cargo test --workspace` → all green.

- [ ] **Step 5: Check the drag by hand**

Run `npm run tauri dev`, open the overlay with the hotkey, drag its top strip; `%APPDATA%\vPrompt\settings.json` shows the new `overlay_pos` within a second of releasing.

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/settings.rs src-tauri/src/app.rs src-tauri/src/overlay.rs src-tauri/src/lib.rs src/ipc.ts src/overlay/Overlay.tsx src/styles.css
git commit -m "feat(overlay): remember the dragged position per overlay"
```

---

### Task 3: Where the caret is (Windows)

**Files:**
- Create: `src-tauri/src/platform/windows/anchor.rs`; register in `src-tauri/src/platform/windows/mod.rs`
- Create: `src-tauri/src/platform/macos/anchor.rs` (stub); register in `src-tauri/src/platform/macos/mod.rs`
- Modify: `src-tauri/src/platform/mod.rs` (`InputAnchor` trait, `Platform.anchor`)
- Modify: `src-tauri/src/overlay.rs:347-400` (`show_overlay_sized` places with the anchor)
- Modify: `src-tauri/src/app.rs` (`LazyUi::show_overlay` passes the remembered position)

**Interfaces:**
- Consumes: `Anchor`, `ScreenRect`, `field_is_useful`, `anchor_position`, `pos_on_screens` (Task 1); `Settings.overlay_pos` (Task 2).
- Produces:
  - `pub trait InputAnchor: Send + Sync { fn anchor(&self) -> Option<Anchor>; }`
  - `Platform.anchor: Box<dyn InputAnchor + Send + Sync>`; Windows `anchor::WinAnchor`, macOS `anchor::MacAnchor` returning `None`.
  - `pub fn show_overlay_at(app, focus, size, at: Option<(i32, i32)>)` in `overlay.rs`; `show_overlay_sized(app, focus, size)` keeps its signature and computes the position itself:
    1. `platform::default_platform().anchor.anchor()` → `Option<Anchor>`;
    2. the monitor under the anchor's left edge (`monitor_from_point` on the caret/field point), else under the cursor, else primary;
    3. if an anchor exists → `anchor_position`; else `settings.overlay_pos` filtered by `pos_on_screens` over `app.available_monitors()`; else `bottom_center` as today.
    `app.try_state::<AppState>()` supplies the remembered positions; when it is absent, behave as today.

- [ ] **Step 1: Write the failing test** — the Windows probe is read from the live desktop, so the testable part is the fallback order. Add to `overlay.rs`:

```rust
#[test]
fn the_anchor_wins_over_the_remembered_position() {
    let screens = [ScreenRect { x: 0, y: 0, w: 1920, h: 1040 }];
    let work = screens[0];
    let got = choose_position(Some(Anchor::Caret { x: 400, y: 300, h: 20 }), Some((5, 5)), &screens, (640, 300), 48);
    assert_eq!(got.0, 400);
    let got = choose_position(None, Some((1200, 700)), &screens, (640, 300), 48);
    assert_eq!(got, (1200, 700));
    let got = choose_position(None, Some((9000, 700)), &screens, (640, 300), 48);
    assert_eq!(got, bottom_center((0, 0, 1920, 1040), (640, 300), 48));
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p vprompt --lib the_anchor_wins`
Expected: compile error — `choose_position` not found.

- [ ] **Step 3: Implement `choose_position`** in `overlay.rs` with the signature `pub fn choose_position(anchor: Option<Anchor>, remembered: Option<(i32, i32)>, screens: &[ScreenRect], win: (u32, u32), margin: i32) -> (i32, i32)`, then `WinAnchor`:

```rust
impl InputAnchor for WinAnchor {
    fn anchor(&self) -> Option<Anchor> {
        // foreground HWND -> GetFocusedElement (skip when the element's
        // CurrentProcessId differs) -> Anchor::Caret from the first rectangle of
        // TextPattern.GetSelection(); else the field's CurrentBoundingRectangle
        // when field_is_useful against the work area of MonitorFromWindow.
    }
}
```

UI Automation is apartment-threaded: wrap the probe in `CoInitializeEx(COINIT_APARTMENTTHREADED)` + `CoUninitialize`, as `terminal_uia.rs` does.

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p vprompt --lib the_anchor_wins` → `1 passed`; `cargo test --workspace` → green.

- [ ] **Step 5: Check by hand**

`npm run tauri dev`; put the caret mid-line in Notepad, press the hotkey: the overlay appears just under that line. Repeat at the bottom of the window (goes above). Click into a terminal (no caret anchor): the overlay uses the dragged position.

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/platform src-tauri/src/overlay.rs src-tauri/src/app.rs
git commit -m "feat(overlay): anchor the overlay at the caret or the focused field"
```

---

### Task 4: Reading and selecting the focused field (Windows)

**Files:**
- Create: `src-tauri/src/insert.rs`; register in `src-tauri/src/lib.rs` (`mod insert;`)
- Create: `src-tauri/src/platform/windows/text_field.rs`; register in `windows/mod.rs`
- Create: `src-tauri/src/platform/macos/text_field.rs` (stub returning `None`/`false`); register
- Modify: `src-tauri/src/platform/mod.rs` (`TextField` trait, `Platform.field`)

**Interfaces:**
- Produces:
  - `pub struct FieldText { pub text: String }`
  - `pub trait TextField: Send + Sync` with
    `fn read(&self, h: WindowHandle) -> Option<FieldText>` (None when `h` is not foreground, has no focused editable text field, the field is a password box, or the text exceeds 200 000 chars),
    `fn selection(&self, h: WindowHandle) -> Option<(usize, usize)>` (UTF-16 offsets),
    `fn select(&self, h: WindowHandle, start: usize, end: usize) -> bool`,
    `fn delete_range(&self, h: WindowHandle, start: usize, end: usize) -> bool` (select, then send VK_DELETE).
  - `Platform.field: Box<dyn TextField + Send + Sync>`.
  - `insert::utf16_len(s: &str) -> usize`, `insert::utf16_offset(s: &str, chars: usize) -> usize`, `insert::locate(hay: &str, needle: &str, hint: usize) -> Option<(usize, usize)>` — the occurrence starting at `hint` when `hay` has one there, else the only occurrence; `None` when absent or several.
  - `pub const MAX_FIELD_CHARS: usize = 200_000;` and `pub fn readable(text: &str) -> bool` (`chars().count() <= MAX_FIELD_CHARS`) in `insert.rs`; `read` returns `None` when `readable` is false.

- [ ] **Step 1: Write the failing tests** in `src-tauri/src/insert.rs`

```rust
#[test]
fn utf16_offsets_count_surrogate_pairs() {
    assert_eq!(utf16_len("ab中文"), 4);
    assert_eq!(utf16_len("😀"), 2);
    assert_eq!(utf16_offset("a😀b", 2), 3);
    assert_eq!(utf16_offset("a😀b", 3), 4);
}

#[test]
fn locate_prefers_the_hinted_occurrence() {
    assert_eq!(locate("fix fix", "fix", 0), Some((0, 3)));
    assert_eq!(locate("fix fix", "fix", 4), Some((4, 7)));
}

#[test]
fn locate_refuses_an_ambiguous_match_without_a_hint() {
    assert_eq!(locate("fix fix", "fix", 1), Some((4, 7)));
    assert_eq!(locate("中文 中文", "中文", 3), None);
    assert_eq!(locate("abc", "中文", 0), None);
}

#[test]
fn a_field_over_the_cap_is_not_readable() {
    assert!(readable(&"字".repeat(MAX_FIELD_CHARS)));
    assert!(!readable(&"字".repeat(MAX_FIELD_CHARS + 1)));
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p vprompt --lib insert::tests`
Expected: compile errors (`insert` module missing).

- [ ] **Step 3: Implement `insert.rs`**, then `WinTextField`:

```rust
impl TextField for WinTextField {
    fn read(&self, h: WindowHandle) -> Option<FieldText> { /* focused element of h, not a password,
        TextPattern.DocumentRange.GetText(-1), length cap */ }
    fn selection(&self, h: WindowHandle) -> Option<(usize, usize)> { /* TextPattern.GetSelection ->
        CompareEndpoints(Start, doc, Start) and (End, doc, Start) */ }
    fn select(&self, h: WindowHandle, start: usize, end: usize) -> bool { /* clone DocumentRange,
        MoveEndpointByUnit(Start, Character, start), MoveEndpointByUnit(End, Character,
        end - doc_len), range.Select() */ }
    fn delete_range(&self, h: WindowHandle, start: usize, end: usize) -> bool { /* select + VK_DELETE */ }
}
```

Offsets come from `CompareEndpoints`, not from counting string characters, so UTF-16 is handled by UIA itself.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo test -p vprompt --lib insert::tests` → `3 passed`; `cargo test --workspace` → green.

- [ ] **Step 5: Live probe**

Add an ignored test `live_field_probe` that prints `read`/`selection` for whatever is focused, and run it with Notepad in front: `cargo test -p vprompt --lib live_field_probe -- --ignored --nocapture`.

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/insert.rs src-tauri/src/lib.rs src-tauri/src/platform
git commit -m "feat(text-field): read, select and delete in the focused field"
```

---

### Task 5: Insert the primary version when the result is ready

**Files:**
- Modify: `crates/vprompt-core/src/template/detect.rs` (`is_terminal_process`, tests)
- Modify: `src-tauri/src/flow.rs` (state, `insert_primary`, `record`, tests)

**Interfaces:**
- Consumes: `TextField` (Task 4), `insert::{locate, utf16_len}`, `Focus` (existing), `Platform.field` (Task 4), `Platform.anchor` (Task 3).
- Produces:
  - `pub fn is_terminal_process(process: &str) -> bool` in `detect.rs` — true for `windowsterminal`, `openconsole`, `conhost`, `cmd`, `powershell`, `pwsh`, `mintty`, `wezterm-gui`, `alacritty`, `warp`, `tabby`, `hyper` (after `norm_process`).
  - `enum Inserted { None, Done { target: WindowHandle, text: String, span: (usize, usize) } }` in `State`, plus `State.insert_ok: bool` (computed at hotkey press).
  - A test-only accessor on `Controller`: `#[cfg_attr(not(test), allow(dead_code))] pub fn inserted_span(&self) -> Option<(usize, usize)>`.
  - `fn insert_primary(self: &Arc<Self>, seq: u64)` on `Controller` — insert and set `Inserted::Done`, or leave `Inserted::None` and let the overlay show both versions.
  - `UiEvent::Inserted { inserted: bool }` (payload `{"inserted": bool}`) so the overlay knows which layout to draw.

- [ ] **Step 1: Write the failing tests**

In `detect.rs`:

```rust
#[test]
fn terminals_are_not_editors() {
    for p in ["WindowsTerminal.exe", "wt.exe", "pwsh", "cmd.exe", "mintty", "wezterm-gui.exe"] {
        assert!(is_terminal_process(p), "{p}");
    }
    for p in ["Code.exe", "pycharm64.exe", "sublime_text.exe", "WINWORD.EXE", "ms-teams.exe"] {
        assert!(!is_terminal_process(p), "{p}");
    }
}
```

In `flow.rs` (with the existing `rig(...)` fakes extended by a `field` fake whose `read` returns the text it was given, and a `focus` fake with `foreground` = the hotkey target):

```rust
#[tokio::test]
async fn the_result_is_typed_into_the_field_and_the_span_recorded() {
    let r = insert_rig("WINWORD.EXE", Some("Hello world"), None).await;
    r.press_and_speak("fix the lock").await;
    assert_eq!(*r.focus.pasted.lock().unwrap(), vec![r.target()]);
    let (start, _end) = r.inserted_span().expect("a span is recorded");
    assert_eq!(start, 11); // the caret started at the end of "Hello world"
}

#[tokio::test]
async fn a_terminal_gets_no_insertion() {
    let r = insert_rig("WindowsTerminal.exe", Some("$ "), None).await;
    r.press_and_speak("fix the lock").await;
    assert!(r.focus.pasted.lock().unwrap().is_empty());
    assert!(matches!(r.state().inserted, Inserted::None));
}

#[tokio::test]
async fn a_moved_foreground_window_gets_no_insertion() {
    let r = insert_rig("WINWORD.EXE", Some("Hello"), Some("Notepad.exe")).await;
    r.press_and_speak("fix the lock").await;
    assert!(r.focus.pasted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_password_field_gets_no_insertion() {
    let r = insert_rig("chrome.exe", None, None).await; // read() = None
    r.press_and_speak("fix the lock").await;
    assert!(r.focus.pasted.lock().unwrap().is_empty());
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p vprompt --lib the_result_is_typed; cargo test -p vprompt-core --lib terminals_are_not_editors`
Expected: compile errors (`is_terminal_process`, `insert_rig`, `inserted` missing).

- [ ] **Step 3: Implement**

At hotkey press, set `st.focus` and `st.insert_ok = !owns_window && window_info is not a terminal && d.field.read(target).is_some()`. In `forward` (flow.rs ~1226), after `record(seq, ev)` returns true and `ev` is `PipelineEvent::Done(_)`, run `spawn_blocking(move || me.insert_primary(seq))`. `insert_primary` re-checks `st.seq`, `st.phase == Processing`, `st.insert_ok`, `d.focus.foreground() == target`; then: `selection()` → `span = (sel.0, sel.0 + utf16_len(text))`; clipboard set; `restore`; `paste_into`; on `Pasted` set `Inserted::Done`, re-read the field and confirm `locate(&field.text, &text, span.0)` matches, else `Inserted::None`; emit `UiEvent::Inserted`. Also call `show_overlay` again so the overlay re-anchors to the moved caret.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo test -p vprompt --lib the_result_is_typed; cargo test -p vprompt --lib a_terminal_gets; cargo test -p vprompt --lib a_moved_foreground; cargo test -p vprompt --lib a_password_field; cargo test -p vprompt-core --lib terminals_are_not_editors`
Expected: all pass; `cargo test --workspace` green.

- [ ] **Step 5: Commit**

```bash
git add crates/vprompt-core/src/template/detect.rs src-tauri/src/flow.rs src-tauri/src/app.rs
git commit -m "feat(dictation): type the structured result into the field"
```

---

### Task 6: Replace what was inserted, or remove it

**Files:**
- Modify: `src-tauri/src/flow.rs` (`choose`, `cancel`, tests)
- Modify: `src-tauri/src/app.rs` (`choose` command unchanged; `cancel` unchanged)

**Interfaces:**
- Consumes: `Inserted` (Task 5), `TextField::{read, select, delete_range}`, `insert::locate`.
- Produces:
  - `choose(v)` when `Inserted::Done { target, text: old, span }`: restore `target`, re-read the field, `locate(&text, &old, span.0)`; if found → `select` → clipboard set to the new text → `paste_into` → re-read and confirm (`locate(&text, new, s.0)` is Some and, unless `old == new`, `locate(&text, old, s.0)` is None) → emit the existing `UiEvent::Copied`; if not found or not selected → set the clipboard and emit `UiEvent::Status { key: "copy_only", message }` without touching the field.
  - `cancel()` with `Inserted::Done`: `restore`, `delete_range(target, span)`; on failure emit `UiEvent::Status { key: "kept", message }`.
  - `src/i18n.ts` strings `replaceFailed` ("已复制；请输入框里还是有刚才那版" / "Copied; the field still has the inserted version") and `keptInPlace` ("没能删掉刚填进去的文字" / "The inserted text was left in place").

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn choosing_the_clean_version_replaces_the_inserted_text() {
    let r = insert_rig("WINWORD.EXE", Some("Hello "), None).await;
    r.press_and_speak("fix the lock").await;
    r.choose(Version::Clean).await;
    let f = r.field.text.lock().unwrap().clone();
    assert!(f.starts_with("Hello 用方案 2 改一下锁"), "{f}");
    assert_eq!(*r.field.selected.lock().unwrap(), vec![(6, 6 + 9)]);
}

#[tokio::test]
async fn an_edited_field_is_not_touched() {
    let r = insert_rig("WINWORD.EXE", Some("Hello "), None).await;
    r.press_and_speak("fix the lock").await;
    r.field.set_text("完全换了内容");
    r.choose(Version::Clean).await;
    assert!(r.field.selected.lock().unwrap().is_empty());
    assert_eq!(r.clip.text.lock().unwrap().as_deref(), Some("用方案 2 改一下锁"));
    assert!(r.status_keys().contains(&"copy_only".to_string()));
}

#[tokio::test]
async fn esc_removes_the_inserted_text() {
    let r = insert_rig("WINWORD.EXE", Some("Hello "), None).await;
    r.press_and_speak("fix the lock").await;
    r.cancel();
    assert_eq!(*r.field.deleted.lock().unwrap(), vec![(6, 6 + 9)]);
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p vprompt --lib choosing_the_clean; cargo test -p vprompt --lib an_edited_field; cargo test -p vprompt --lib esc_removes`
Expected: failures — the field is untouched and nothing is selected/deleted (the fakes record no calls).

- [ ] **Step 3: Implement** the `choose` branch and the `cancel` branch; clear `st.inserted` on both; keep the existing hide-after-copy timing.

- [ ] **Step 4: Run to verify they pass**

Run the three commands above → pass; `cargo test --workspace` → green.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/flow.rs src-tauri/src/app.rs src/i18n.ts
git commit -m "feat(dictation): replace or remove the inserted text on choice"
```

---

### Task 7: The overlay shows one column plus the other structures

**Files:**
- Modify: `src/overlay/Overlay.tsx`, `src/styles.css`, `src/i18n.ts`

**Interfaces:**
- Consumes: `UiEvent::Inserted { inserted }` (Task 5); `UiEvent::Status` keys `copy_only` and `kept` (Task 6), which the overlay's existing `useEvent("status", …)` handler shows.
- Produces: with `inserted === true` the results area renders the clean column full width (`.ov-body.single`) and the template picker; the structured column and its `Enter` hint are hidden. `Shift+Enter`/`Enter` still choose `clean`. The status line shows `t.replaceFailed` for key `copy_only` and `t.keptInPlace` for key `kept`.

- [ ] **Step 1: Implement the layout switch** (`inserted` from the event; `single` layout already exists in `styles.css`).

- [ ] **Step 2: Type-check and build**

Run: `npx tsc --noEmit && npm run build`
Expected: no errors.

- [ ] **Step 3: Check by hand**

`npm run tauri dev`; dictate into Notepad: the text appears in Notepad at once, the overlay shows only the clean column and the template list; switching the template replaces the text; Esc removes it.

- [ ] **Step 4: Commit**

```bash
git add src/overlay/Overlay.tsx src/styles.css src/i18n.ts
git commit -m "feat(overlay): one column with other structures after an insertion"
```

---

### Task 8: The everyday-app matrix

**Files:**
- Modify: `docs/e2e-results.md`

**Interfaces:** none.

- [ ] **Step 1: Run the checks** for each app in the spec's list (Notepad, Word, Edge web field, Chrome, Teams, Outlook, WeChat) plus a terminal: caret anchoring, auto-insert, template switch replaces, clean replaces, Esc removes, and one app where the field is edited between insertion and choice (copy-only notice). Record the result per app in `docs/e2e-results.md`.

- [ ] **Step 2: Commit**

```bash
git add docs/e2e-results.md
git commit -m "test: caret overlay and insert-first results across everyday apps"
```

---

## Self-review notes

- Spec coverage: placement (Tasks 1, 3), remembered position and drag (2), insert-first conditions (5), replacement and fallback (6), overlay contents (7), app matrix (8). macOS stubs are in Tasks 3 and 4.
- The two calls the spec leaves open are pinned: `ANCHOR_GAP = 8`, `MAX_FIELD_CHARS = 200_000`, 3 still polls at 100 ms.
