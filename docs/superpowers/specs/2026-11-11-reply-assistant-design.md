# vPrompt: reply assistant (galgame-style)

Date: 2026-11-11. Agreed with the user in chat.

## Why

In Teams, the user wants to see what a message from their manager is really asking and what risk it carries. They then want to pick a good reply quickly, the way a visual novel ("galgame") stops and offers 3–4 dialogue choices.

## How it works

1. **Trigger.** A separate global hotkey, default **Alt+Shift+R**, configurable in Settings (same capture field, validation and conflict handling as the dictation hotkey). It works only after onboarding is done, like the dictation hotkey.
2. **Read the conversation.**
   - If the foreground window is Teams (desktop `ms-teams.exe` / `Teams.exe`, or a browser tab titled "… | Microsoft Teams"), read the visible conversation through UI Automation: the last ~12 messages, each with author and text.
   - The target is **the other side's latest message**, meaning the newest contiguous block of messages not written by the user. The earlier messages are context.
   - Telling "me" from "them" uses whatever Teams exposes: own-message markers or alignment in the UIA tree, or the signed-in display name. The implementer verifies this on the real app, and the heuristic and its fallback are documented.
   - **Fallback, for other apps or when the read fails:** use the current text selection. Copy it (simulate Ctrl+C), read the clipboard, and restore the clipboard afterwards. If there is no selection either, show "先选中对方的消息再按 Alt+Shift+R / Select the message first, then press Alt+Shift+R" and stop.
   - It does not tell managers from other people: it always analyses the other side's latest message.
3. **Analyse.** One LLM call with a strict JSON schema returns:
   - `intent`: one sentence;
   - `risk`: `low` / `medium` / `high`, plus one sentence on why;
   - `replies`: 3–4 items, each with:
     - `text`: the reply, ready to send;
     - `reason`: why choose it, a few words;
     - `analysis`: the likely effect or trade-off, 1–2 sentences.

   The replies differ in stance (e.g. commit / commit with a condition / ask for time / push back politely) and never invent facts, dates or numbers the user can't stand behind. Where a commitment needs a concrete value the user must decide, they use placeholders like `[时间]` / `[time]`.

   The output language follows the language of the analysed message.
4. **Galgame overlay.** A new overlay mode:
   - **Header:** sender + time if available; the quoted message, truncated with "展开" to expand; intent; and the risk badge with its reason.
   - **Choices:** 3–4 cards numbered [1]–[4], each showing the reply text, 原因 and 分析.
   - **Keys:** 1–4 or a click picks a card. Esc or the 放弃 button discards. Pick hotkeys on screen.
   - **Loading:** a short "分析中…" state with the quoted message shown, and no layout jump when the cards arrive.
5. **After picking.**
   - The chosen reply opens in an edit box (textarea).
   - The user can edit by keyboard, or hold the **dictation** hotkey and speak an instruction ("语气再软一点", "加上我下午三点前回复"). That instruction rewrites the reply: one LLM call with the original message, the current reply and the spoken instruction. Show 「改写中…」 while it runs; it can be cancelled.
   - 「复制 / Copy」 or Ctrl+Enter copies and hides, and focus returns to Teams. 「返回 / Back」 returns to the choices.
6. **Modes and privacy.**
   - It follows the current mode: cloud (OpenAI, with redaction before sending) or local (llama-server, nothing leaves the machine).
   - Message text is never written to disk.
   - The log line has only `reply_assist: source=<teams_uia|selection|none> msgs=<n> risk=<l|m|h> choices=<n> ms=<t>`, with no message or reply text.

## Out of scope

- Background listening and auto-popup; Microsoft Graph or account login.
- A list of who counts as a manager.
- Auto-sending into Teams (the user pastes).
- Slack, WeChat and other UIA readers (they go through the selection fallback).
