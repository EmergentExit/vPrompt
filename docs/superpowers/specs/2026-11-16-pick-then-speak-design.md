# Pick-then-speak and auto-paste — design

Date: 2026-11-16. Requested by the user on 2026-11-16 (items 1 and 2).

## Intent

1. The dictation hotkey no longer records straight away. It opens the overlay,
   the user picks the prompt template (the detected one is preselected), then
   **holds Space** to speak and releases to stop.
2. When the user confirms a version, the text is **pasted at the cursor** of the
   window they came from (simulated Ctrl+V), in addition to being copied.

This replaces two earlier decisions: "hold the hotkey to speak" and "copy only,
never paste".

## Goals / non-goals

- Goal: an accidental hotkey press costs nothing (Esc / Discard, no audio taken).
- Goal: picking a template before speaking means the first generation already
  uses the right template; the post-generation dropdown and 中/EN toggle stay.
- Non-goal: the reply assistant (Ctrl+Alt+R) is unchanged, including the
  "hold the dictation hotkey to speak an instruction" step in its edit box.
- Non-goal: a setting to turn auto-paste off (not asked for).

## Flow

```
Idle ──hotkey press──▶ Picking ──Space down──▶ Listening ──Space up──▶ Processing ──Enter──▶ (paste) ──▶ Idle
                          │ Esc / Discard                 │ Esc                       │ Esc / Discard
                          ▼                               ▼                           ▼
                        Idle (focus restored)           Idle                        Idle
```

### Picking (new `Phase::Picking`, UI `"picking"`)

- `press()`:
  - Everything that gated `press` before still applies (onboarding, mic test,
    reply routing). Listening → ignored (key repeat). **Picking → ignored.**
  - Processing → the running utterance is aborted and the picker opens again
    (as a second press did before).
  - Picking → the overlay is shown and focused again (the user may have clicked
    away; the picker is always-on-top, so it looks open but gets no keys).
  - Records the foreground window as `st.focus` (own window → keep the previous
    one), detects the template from its process/title, sets `st.tpl`.
  - Emits `Phase(Picking)` and `Template{id, lang}`, then `show_overlay(true)`
    (the overlay takes focus so it receives Space). `focus_taken = true`.
  - Does **not** start the recorder and does **not** spawn the capture.
- `set_template(id)`: Picking only. Unknown id → `Err`. A changed id is logged
  as `detected_by=user`. Updates `st.tpl`
  (`lang` = pinned language for custom templates, else the title language;
  agent → settings language; `lang_overridden = false`) and emits `Template`.
- `record_start()`: Picking only (else `Err("not picking")`). Spawns the capture
  with `target = Some(st.focus)` (the overlay is in front, so the terminal must
  be read by handle), starts the recorder, `pressed_at = now`, emits
  `Phase(Listening)`. Mic failure → back to Picking with the error shown (Esc
  then restores the focus); the overlay must not vanish while it holds focus.
- `release()` (Space up, or `tick` after MAX_HOLD): unchanged; Picking → no-op.
  `MIN_HOLD` still applies to the Space hold.
- `cancel()`: Picking → `to_idle` + focus restored (like Listening without the
  recorder stop).
- Reply hotkey while Picking: the existing "dictation in progress gives way"
  branch sets Idle; it must not call `recorder.stop()` for Picking, and the
  chat it reads is the window the dictation came from (the overlay is in front).

### Overlay UI in `picking`

- Top bar unchanged (session label / ▾ for the agent template, Discard).
- Body: a vertical list of templates — built-ins in `BUILTIN_TEMPLATES` order,
  then custom ones — each row `[n] name`, current one highlighted.
  - ↑/↓ move, `1`–`9` jump, click selects; each selection calls
    `api.setTemplate(id)`.
- Space: `keydown` with `!e.repeat` and the target not an input → `api.recordStart()`;
  `keyup` → `api.recordStop()` (= `release`), sent only after the start call
  settled (the two run on different threads; a stop arriving first is a no-op). The Space that was part of the
  hotkey chord never reaches the webview as a keydown (RegisterHotKey swallows
  it), so the first real Space press is a fresh one. A `blur` while listening
  also calls `recordStop()`.
- Footer hint (zh): `松开热键后，按住空格说话 · ↑↓ / 数字 选模板 · Esc 放弃`;
  (en): `Release the hotkey, then hold Space to speak · ↑↓ / digits pick a template · Esc discard`.
- Listening and Processing screens unchanged, except the listening hint reads
  `松开空格结束` / `Release Space to stop`.
- Onboarding / Settings copy: "按这个键打开窗口，再按住空格说话。默认 Ctrl+Shift+Space"
  / "Press this key to open the window, then hold Space to speak. Default Ctrl+Shift+Space".

### Auto-paste (`choose`)

After the clipboard write and `focus.restore(focus)`:

1. `focus.paste_into(focus) -> PasteOutcome` (new `Focus` method, default
   `NotForeground`). Windows implementation:
   - wait up to 300 ms until `GetForegroundWindow() == focus`; else `NotForeground`;
   - if the target process is elevated and we are not → `Elevated`
     (`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `OpenProcessToken(TOKEN_QUERY)`
     + `GetTokenInformation(TokenElevation)`; any failure to query → treat as
     not elevated and try);
   - wait up to 500 ms for Ctrl/Alt/Shift/Win to be up (reuse the modifier wait);
     still held → `KeysHeld` (Ctrl+V would become Ctrl+Shift+V / Win+Ctrl+V);
   - `SendInput` Ctrl down, V down, V up, Ctrl up → `Pasted`; fewer than 4
     inputs accepted (UIPI) → `Elevated`.
   - A target whose token cannot be read while we are not elevated counts as
     elevated. `choose` skips the paste (→ `NotForeground`) when the return
     window is one of our own (Settings was in front at the press).
2. `Copied { version, pasted: PasteOutcome }` is emitted. UI status text:
   - `Pasted` → `已粘贴` / `Pasted`
   - `NotForeground` → `已复制，窗口已切换，请自己按 Ctrl+V` / `Copied; the window changed, press Ctrl+V yourself`
   - `Elevated` → `已复制；目标是管理员窗口，请自己按 Ctrl+V` / `Copied; that window runs as administrator, press Ctrl+V yourself`
   - `KeysHeld` → `已复制；有按键没松开，请自己按 Ctrl+V` / `Copied; a modifier key was still held, press Ctrl+V yourself`
3. Hide after `HIDE_AFTER_COPY` as before (the overlay must be hidden *after*
   the paste so the target keeps focus; the order is restore → paste → hide).

The text stays on the clipboard in every case.

### Logging / privacy

- Log lines: `press -> picking (template <id>)`, `record start`, `release`,
  `paste: <outcome>`. No text, no window title.

## Tests (flow.rs fakes)

- `press_opens_picker_without_recording`: after `press`, phase Picking, recorder
  not started, `shows == [true]`, events contain `phase:picking` and `template`.
- `record_start_then_release_runs_the_pipeline`: press → record_start → advance
  1 s → release → Done; capture read the terminal of `WindowHandle(4242)` by handle.
- `set_template_changes_the_first_generation`: press (terminal → agent) →
  set_template("email") → record_start/release → the LLM received the email
  template job; `template` event emitted with `email`.
- `second_press_while_picking_is_ignored`; `record_start_outside_picking_errs`.
- `cancel_while_picking_restores_focus_and_hides` (no `recorder.stop`).
- `choose_pastes_into_the_original_window`: FakeFocus `paste_into` returns
  `Pasted`; `Copied{pasted: Pasted}` emitted; order restore → paste.
- `choose_reports_not_foreground_when_focus_moved`: fake returns NotForeground;
  no error, `Copied{pasted: NotForeground}`.
- `reply_hotkey_while_picking_closes_picker` (no recorder stop).
- `overlay.rs`: `Phase::Picking` → `"picking"`; `Copied` payload has `pasted`.
- Existing `hold()` helper = press + record_start + advance + release.
