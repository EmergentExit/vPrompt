# vPrompt: per-app prompt templates

Date: 2026-11-10. Decided with the user in chat. Extends the desktop MVP; see `2026-11-07-desktop-mvp-design.md`.

## Why

vPrompt was built for coding agents. The user also writes in email, Piazza, Teams and LinkedIn and wants the same flow there. Hold the hotkey and speak: the overlay shows the clean version and a version shaped for the app the user is typing in.

## What the user sees

- **Two columns, unchanged in layout:**
  - left: **clean version** (the user's own words, cleaned);
  - right: **template version** for the detected app.
  - In a coding agent the right column is exactly today's structured version.
- **Right-column header:**
  - a **template dropdown**, showing the current template;
  - a **中 / EN toggle**, showing the current output language.
- **Changing the template** generates that template's version on demand, from the current (possibly edited) clean text. Other templates are never generated ahead of time.
- **Toggling 中/EN** regenerates the right column in the other language. The clean column is never translated.
- Both changes apply to this utterance only. The next press re-detects.
- **Unrecognised app:** show only the clean column (single-column layout, as for short inputs today). The dropdown is still there, so the user can pick a template, which adds the right column.
- **Unchanged:**
  - copy buttons, Discard, editing and sync;
  - Enter copies the template version, Shift+Enter copies clean;
  - in single-column mode, Enter copies clean.

## Built-in templates (cannot be deleted)

| id | name zh / en | Output | Detected when the foreground window is… |
|---|---|---|---|
| `agent` | 编程 Agent / Coding agent | today's structured version (s4 + context block, refs, fidelity check), unchanged | Windows Terminal, conhost/cmd/PowerShell, VS Code, Cursor, Windsurf, JetBrains IDEs, Claude desktop, Codex desktop |
| `email` | 邮件 / Email | subject line, greeting, body, sign-off | Outlook (classic `OUTLOOK.EXE`, new `olk.exe`); a browser whose title contains Gmail, Outlook or 邮件/Mail |
| `piazza` | Piazza | title, then the question: background, what I tried, the specific question | browser title contains Piazza |
| `teams` | Teams | short, conversational chat message | `ms-teams.exe` / `Teams.exe`; browser title contains Microsoft Teams |
| `linkedin` | LinkedIn | professional post or direct message (the model picks from the content), professional tone | browser title contains LinkedIn |
| `plain` | 纯文字 / Plain | no right column (clean only) | fallback for anything else |

Detection notes:
- **Browsers:** Chrome, Edge, Firefox, Brave, Arc, Opera. Detection uses the window **title**, which carries the active tab's title.
- **Order:** user templates are matched first, then built-ins. Within each group, the first match wins.

## Output language

- **Agent template:** unchanged; uses the Settings output language.
- **All other templates:** follow the page.
  - If the window title has ≥ 30 % CJK characters among its letters and CJK, use zh.
  - If it has ≥ 3 Latin words and < 10 % CJK, use en.
  - Otherwise use the spoken language (majority script of the transcript).
- The overlay 中/EN toggle overrides this for the current utterance.
- **Custom templates** can pin a language: auto, zh or en.

## Custom templates

Settings gets a 「模板 / Templates」 section:
- **List:** built-ins are read-only, each with a 「复制 / Duplicate」 action; user templates can be added, edited and deleted.
- **Fields:**
  - name;
  - instructions (free text: what the output should look like);
  - match rules: process names and window-title keywords, comma-separated;
  - language: auto, zh or en.
- Stored in `settings.json`. Bad input (empty name, no instructions) is rejected inline. zh and en UI text.

## Generation

- **One call per utterance (unchanged):** the call produces the clean text plus the detected template's output. The agent template keeps today's exact s4 prompt and schema; the shared base stays byte-identical, so the goldens still pass.
- **Non-agent templates:**
  - The same clean rules apply.
  - The template part of the prompt is that template's instructions plus the output language.
  - The JSON shape is `{clean, output}`. No refs.
- **Switching template or language:** one call that takes the current clean text and returns only `output`.
  - Local: about 1 s. Show 「生成中…」 in the right column.
  - Keys and copy are blocked while it runs, the same as the edit "updating" state.
  - It can be cancelled by Discard.
  - A late result for a replaced utterance is ignored.
- **Fidelity check:** only for agent. Non-agent outputs legitimately add greetings, a subject and similar.
- **Short inputs (< 20 chars):** agent keeps its clean-only rule. Other templates still generate, because a two-line Teams message is normal.

## Privacy

- Session, terminal, git and project context is captured and sent only when the template is `agent`.
- For other templates nothing beyond the transcript leaves the machine, and hotwords come from the personal/project vocabulary only.
- The window title and process name are read locally and never sent.
- The utterance log line gains `template=<id> lang=<zh|en> detected_by=<process|title|fallback|user>`. It must contain no title text.

## Not in scope

- Reading page content beyond the window title (no UIA scraping of browsers).
- Auto-paste.
- Per-app memory of the last manually chosen template.
- Mac.
