# Caret-anchored overlay and insert-first dictation — design

Date: 2026-12-04.

## Problem

1. The overlay always appears at the bottom centre of the monitor under the
   cursor. Terminal, chat and mail inputs usually sit there, so it covers the
   field being dictated into.
2. The dictation result needs Enter (structured) or Shift+Enter (clean). Almost
   always the structured version is taken, so the choice is a keystroke that
   stands between the user and their text.

The user's brief: put the overlay where the caret / input box is; when there is
none, use the position the user last dragged it to. Insert the structured text
straight into the field, and let the overlay offer only the clean version and
the other structures. Picking one must replace what was inserted. Terminals are
out of scope for insertion and replacement; everyday apps must work.

## Decisions

### Placement, in order

1. **Caret.** UI Automation `TextPattern` selection range (Windows), the AX
   selected-text range (macOS). Position = just below the caret line, 8 px gap;
   above it when the space below the caret within the monitor's work area is
   less than the overlay height + 8 px. Left edge aligned to the caret, clamped
   8 px inside the work area.
2. **Focused input.** The focused element's bounding rectangle, when it is
   editable (`IsTextPatternAvailable` / AX editable) and smaller than 70 % of the
   work area (an editor filling the screen is not a useful anchor). Below its
   bottom edge, or above its top edge when there is no room.
3. **Remembered drag position**, per overlay kind (dictation, reply assistant).
   Ignored when it no longer falls on a connected monitor.
4. **Bottom centre of the monitor under the cursor** (today's default).

Placement runs when the overlay is shown — for dictation that is before the
user speaks, so the overlay is already at the caret while listening — and again
after the text is inserted, since the caret has then moved to the end of it.
Both reads happen while the target window still has focus, before the overlay
takes it.

The overlay's top strip drags the window. Releasing stores the position as the
remembered one. A caret anchor still wins on the next show; dragging never
turns anchoring off.

Reply assistant overlay: placement rules 1–4, nothing else changes there.

### Dictation: insert first

After the result is ready, the version Enter pastes today (the structured one,
or the clean one for a `suspect` result) is inserted at the caret — but only when
all of these hold:

- the target window is still the foreground one, and the overlay is not the
  focused window;
- the focused element is editable, readable and selectable through `TextPattern`
  — the same condition replacement needs, so "picking a version replaces it" is
  promised only where it can be kept;
- it is not a password field (`IsPassword`);
- the app is not a terminal. Terminals are `windowsterminal`, `openconsole`,
  `conhost`, `cmd`, `powershell`, `pwsh`, `mintty`, `wezterm-gui`, `alacritty`,
  `warp`, `tabby`, `hyper` — a new list next to `AGENT_PROCESSES` in
  `crates/vprompt-core/src/template/detect.rs`, because `AGENT_PROCESSES` also
  holds editors (VS Code, JetBrains, Zed, Sublime) and Claude/Codex desktop,
  which do get insertion.

The field text is read whole to find the inserted span; fields longer than
200 000 characters are treated as unreadable (no insert-first), so a huge
document falls back to the two-version overlay instead of a slow read.

Otherwise the current behaviour stands: the overlay shows both versions,
Enter/Shift+Enter paste.

Insertion and replacement use the existing "restore the target window's focus →
send Ctrl+V (⌘V) → give the overlay focus back" path. The overlay then shows:

- the **clean version**;
- **other structures** (the template picker): choosing one regenerates the
  structured text with `switch_template` and replaces it in the field;
- Enter: accept, close; Esc: remove what was inserted, close.

### Replacing what was inserted

Preferred, and the only path that counts as supported:

1. Read the field's text through `TextPattern` (`DocumentRange`), find the
   inserted string exactly; select that range; paste the new text over it.
2. Verify by reading the field again: the new text is there and the old one is
   not. On a failed verification, stop touching the field.

When the field's text cannot be read or the inserted string is no longer found
verbatim (the user edited it, or the app has no `TextPattern`), nothing is
replaced: the chosen version goes to the clipboard and the overlay says so in
one line ("已复制；请输入框里还是有刚才那版" / "Copied; the field still has the
inserted version"). Esc in that case leaves the text in place and says so.

Undo-based replacement (Ctrl+Z, then paste) is explicitly rejected: without
reading the field there is no way to tell whether the undo removed our insertion
or the user's own typing, and vPrompt has no global keyboard hook to rule out
typing.

## What each app must do

Insertion and replacement must be verified, by hand, in: Notepad (Windows 11),
Word, Edge (web text field), Chrome, Teams, Outlook, WeChat. Terminals keep
today's behaviour (two-version overlay, Enter/Shift+Enter) and are not expected
to auto-insert.

## Storage

Two new settings fields with defaults, so old settings files load unchanged:

- `overlay_pos`: `Option<(i32, i32)>` — dictation overlay, physical px;
- `reply_overlay_pos`: `Option<(i32, i32)>` — reply assistant.

Saved silently when a drag ends (no Save button involved).

## Out of scope

- Terminal insertion and replacement.
- Anchoring to non-text editors (image editors, canvas apps).
- Any change to what the reply assistant produces.

## Verification

- Unit tests: placement maths (caret, field, remembered, default; clamping;
  above/below), the remembered position on a disconnected monitor, the
  insert/first decision matrix (focus moved, password field, terminal,
  not editable), replacement verification (found, not found, changed by the
  user, unreadable field).
- Hand checks in the app list above, with the result recorded in
  `docs/e2e-results.md`.

## Build order

Windows first, with the Mac paths (`AX` caret and field bounds, `⌘V`) following
the same rules in a separate change once the Windows behaviour is settled.
