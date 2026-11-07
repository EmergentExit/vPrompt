# vText Desktop MVP (Windows) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Windows tray app. You hold a hotkey and speak, then release it. The app recognizes the current Claude Code or Codex session and uses the names from the session, git, the terminal and the project as hotwords. It shows a clean version and a structured version, the structured one with references resolved. You pick one and it goes to the clipboard.

**Architecture:**
- A Cargo workspace with three crates:
  - `vtext-core`: pure logic and HTTP clients, testable without Tauri.
  - `vtext-hook`: a tiny console binary that Claude Code hooks call.
  - `src-tauri`: the app, holding the platform layer, the local runtime, the tray, the hotkey and the windows.
- The UI is React and TypeScript: an overlay window and a settings/onboarding window.
- Behaviour that asr-bench already validated is ported 1:1. It is pinned by golden vectors exported from the Python code.

**Tech Stack:**
- Rust (stable, MSVC) and Tauri 2, with the `tauri-plugin-global-shortcut` plugin.
- Audio and files: `cpal`, `hound`.
- Clipboard: `arboard`. Credentials: `keyring` (Windows Credential Manager).
- Windows APIs: the `windows` crate, for UI Automation, the foreground window and the UI language.
- HTTP: `reqwest` (rustls, multipart, stream). Tests mock it with `mockito`.
- Text: `regex`, `pinyin`, `serde`/`serde_json`.
- Frontend: React 18, TypeScript and Vite, built with npm.

**Spec:** `docs/superpowers/specs/2026-11-07-desktop-mvp-design.md`. The reference implementation is `E:\项目\vText\asr-bench` (Python, read-only) and `E:\项目\工具\local_asr\llamacpp_asr.py`.

## Global Constraints

- Windows first. Every OS-specific call goes behind the `platform` traits (Task 13), so a macOS implementation can be added without touching other code.
- No Python at runtime. Local models run only through `llama-server`; cloud runs through HTTPS to OpenAI.
- **Cloud models:**
  - ASR is `gpt-4o-transcribe`, with hotwords in `prompt`.
  - The LLM is `gpt-6-luna`, called with `reasoning_effort: "none"`, `response_format` json_schema strict and `max_completion_tokens`.
- **Local tiers** (spec, "本地模式的硬件"):
  - **GPU tier** (NVIDIA, VRAM ≥ 6 GB): R2T2-Q4_K_M plus `mmproj-r2t2-f16`, and Gemma 4 E4B Q4_K_M. Started with `-ngl 99`.
  - **CPU tier**: the same R2T2 with `-ngl 0 --no-mmproj-offload`, and Qwen3.5-2B Q4_K_M with `-ngl 0`.
  - LLMs get `chat_template_kwargs: {enable_thinking: false}`.
- **Struct prompt:** the asr-bench s4 text, verbatim.
  - Short inputs (under `SHORT_INPUT_CHARS = 20` non-space chars) yield the clean version only, with template `none`.
  - Fidelity checks (`ratio_ok`, `find_additions`, `find_drops`) fall back to the clean version or the transcript, exactly as `postprocess_struct` does.
- **Output language:** `auto` maps to `en` if the UI language is English, otherwise `zh`. The setting accepts `auto | zh | en`.
- **Current session** = the session with the most recent *user-side* event. A manual pick in the overlay takes priority for 10 minutes.
- **Cloud privacy:** all context text sent to OpenAI goes through `redact()` first. In local mode nothing leaves the machine except model downloads.
- **Secrets:** the API key lives only in Windows Credential Manager (service `vText`, user `openai`). It is never written to settings, logs or crash output.
- **Model download URLs** are configurable in settings, defaulting to local dev paths under `E:\项目\工具\models`. The R2T2 license must be accepted, and the acceptance recorded, before its download starts.
- **Repo hygiene:** no models or binaries in git. Code comments are in English. User-facing UI text comes in zh and en.

## Review Focus

1. **Hook and session edge cases.**
   - Two Claude Code sessions in the same `cwd`: the current session must be the one where the user last typed, not the newest file.
   - A session JSONL that is huge or mid-write, with a truncated last line, must be read without error.
2. **Hold-to-talk robustness.**
   - The key is released before recording has started.
   - A very short press (< 300 ms) must be ignored, with no API call made.
   - The key is released while the overlay is still busy with the previous utterance: cancel the old one.
3. **Streaming JSON that never closes.** The model stops mid-string or the stream times out. The UI must still show the clean text received so far and then fall back. It must never hang in the "loading" state.
4. **Redaction misses and over-redaction.**
   - OpenAI keys (`sk-…`, `sk-proj-…`), `ghp_…`, `AKIA…`, `Bearer …`, `password=`, PEM blocks and `user:pass@host` URLs must be masked.
   - Code names like `password_field` or `token_count` must not be masked.
5. **Focus and clipboard.** After a version is picked, focus must return to the window that was in front when the hotkey was pressed. If the clipboard is locked by another process, retry 5× at 50 ms, then show "复制失败".

---

## File Structure

```
Cargo.toml                       # workspace: crates/vtext-core, crates/vtext-hook, src-tauri
package.json, vite.config.ts, tsconfig.json, index.html
AGENTS.md, CLAUDE.md (@AGENTS.md), README.md, .gitignore
tools/export_golden.py           # runs with asr-bench's venv, writes crates/vtext-core/tests/golden/*.json
crates/vtext-core/src/
  lib.rs
  text/{rules.rs, normalize.rs, phonetic.rs, metaphone.rs, matcher.rs}
  check/{output.rs, numbers.rs}          # parse_struct, clean_output, ratio_ok, find_additions/drops, partial_field
  prompt/{struct_prompt.rs, lang.rs, schema.rs, s4/*.md}   # s4 text copied verbatim from asr-bench
  redact.rs
  context/{claude.rs, codex.rs, git.rs, project_vocab.rs, terminal.rs, vocab.rs, events.rs, current.rs}
  client/{openai_asr.rs, llama_asr.rs, chat_stream.rs, sse.rs}
  pipeline.rs                    # Utterance -> stream of PipelineEvent
  hook_install.rs                # merge/remove hooks in ~/.claude/settings.json
crates/vtext-core/tests/golden/*.json, tests/*.rs
crates/vtext-hook/src/main.rs    # reads hook JSON on stdin, appends to events file
src-tauri/src/
  main.rs, app.rs (state, commands), settings.rs, tray.rs, hotkey.rs, overlay.rs
  platform/{mod.rs (traits), windows/{audio.rs, clipboard.rs, focus.rs, credentials.rs, ui_lang.rs, terminal_uia.rs}}
  audio_proc.rs                  # resample to 16 kHz mono, energy VAD trim, WAV encode (pure, unit-tested)
  local/{hardware.rs, server.rs, models.rs, download.rs}
src/ (React)
  overlay/Overlay.tsx, settings/Settings.tsx, onboarding/Onboarding.tsx, ipc.ts, i18n.ts
```

---

### Task 0: Toolchain (needs the user's OK before running)

**Files:** none in the repo.

- [ ] **Step 1: Install the MSVC build tools.**
  - Command: `winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --installPath E:\BuildTools"`.
  - Some shared components still land on C:. C: has about 24 GB free, and the install needs about 6 GB.
- [ ] **Step 2: Install Rust on E:.**
  - Set the user env vars `RUSTUP_HOME=E:\rust\rustup` and `CARGO_HOME=E:\rust\cargo` first.
  - Then run `winget install Rustlang.Rustup` and `rustup default stable-x86_64-pc-windows-msvc`.
- [ ] **Step 3: Verify.**
  - Run `cargo --version && rustc --version && node --version` in a new shell.
  - Expected: all three print versions.

### Task 1: Workspace scaffold

**Files:** create everything under "File Structure" as empty modules, plus `AGENTS.md`, `CLAUDE.md`, `.gitignore` (`target/`, `node_modules/`, `dist/`, `*.gguf`, `.env`), `README.md` (one paragraph plus dev commands).

**Interfaces — Produces:** crate names `vtext_core`, `vtext_hook`, the Tauri app `vtext`; npm scripts `dev`, `build`, `tauri`.

- [ ] **Step 1: Generate the Tauri app.**
  - Run `npm create tauri-app@latest` with the React + TypeScript template and npm. Name the app `vtext`, identifier `dev.vtext.app`, into the repo root.
  - Move the Cargo workspace root to the repo root.
- [ ] **Step 2: Add the two crates.**
  - Add `crates/vtext-core` (lib) and `crates/vtext-hook` (bin, `[[bin]] name = "vtext-hook"`).
  - `src-tauri` depends on `vtext-core`.
- [ ] **Step 3: Write `AGENTS.md`.**
  - Test commands: `cargo test --workspace`, `npm run build`.
  - Rules: asr-bench is the read-only reference, golden files are regenerated only via `tools/export_golden.py`, never commit models or keys.
- [ ] **Step 4: Verify.**
  - Run `cargo test --workspace` and `npm run tauri build -- --debug --no-bundle`.
  - Expected: 0 tests pass, and the debug exe builds.
- [ ] **Step 5: Commit** `chore: tauri 2 workspace scaffold`.

### Task 2: Golden export + spoken rules + normalize

**Files:** create `tools/export_golden.py`, `text/rules.rs`, `text/normalize.rs`, `tests/golden_text.rs`.

**Interfaces — Produces:**
- `pub fn spoken_fix(t: &str) -> String`
- `pub fn normalize(text: &str, fillers: &[&str]) -> String`
- `pub fn tokenize(normalized: &str) -> Vec<String>`
- the golden loader `tests/common::golden(name) -> serde_json::Value`

- [ ] **Step 1: Write `tools/export_golden.py`.**
  - It takes `--asr-bench PATH`, adds it to `sys.path`, and for each section writes `crates/vtext-core/tests/golden/<section>.json` as a list of `{input…, expected…}`.
  - Inputs come from the asr-bench test files' literal strings, from `ab-data*/朗读稿.md` sentences, and from `data/vocab.txt`.
  - Sections:

    | Section | What it captures |
    |---|---|
    | `rules` | `spoken_fix` |
    | `normalize` | `normalize` and `tokenize` with the fillers from asr-bench config |
    | `phonetic` | `phonetic_key` |
    | `matcher` | `HotwordMatcher(vocab).apply(text)` → text and candidates |
    | `join_split` | |
    | `output` | `clean_output`, `ratio_ok`, `parse_struct` (incl. errors), `find_additions`, `find_drops` |
    | `prompt` | `build_struct_messages(text, vocab, lang)` for zh/en, empty/non-empty vocab |
    | `lang` | `resolve_output_lang` |
    | `context` | `read_claude_session` on fixture JSONL files the script also writes; `terminal_names`; `context_vocab` |

  - Run it with: `E:\项目\vText\asr-bench\.venv\Scripts\python tools\export_golden.py --asr-bench E:\项目\vText\asr-bench`.
- [ ] **Step 2: Write the failing tests.**
  - `golden_rules` asserts `spoken_fix(case.input) == case.expected` for every case.
  - `golden_normalize` does the same for `normalize` and `tokenize`.
  - Run: `cargo test -p vtext-core --test golden_text`. Expected: FAIL (unimplemented).
- [ ] **Step 3: Port the code** from `asrbench/correct/rules.py` and `asrbench/normalize.py`.
  - Rust `regex` has no lookbehind. Implement the `(?<=X)…(?=Y)` rules with explicit capture-and-reinsert loops.
  - Keep the rule order identical.
- [ ] **Step 4: Run the tests.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): golden export, spoken rules, normalize`.

### Task 3: Phonetic key + hotword matcher

**Files:** create `text/metaphone.rs`, `text/phonetic.rs`, `text/matcher.rs`, `tests/golden_phonetic.rs`.

**Interfaces — Produces:**
- `pub fn phonetic_key(text: &str) -> String`
- `pub fn join_split_vocab(text: &str, vocab: &[String]) -> String`
- `pub struct HotwordMatcher { .. }` with:
  - `new(hotwords: &[String], replace_at: f64 /*0.85*/, suggest_at: f64 /*0.6*/)`
  - `apply(&self, text: &str) -> MatchResult { text: String, replaced: Vec<Hit>, candidates: Vec<String> }`

- [ ] **Step 1: Write the failing tests.**
  - `golden_phonetic_key`, `golden_join_split`, `golden_matcher` assert equality with every golden case.
  - Add one explicit case: `phonetic_key("克劳德") == phonetic_key("Claude")` (KLT).
  - Run: `cargo test -p vtext-core --test golden_phonetic`. Expected: FAIL.
- [ ] **Step 2: Port jellyfish's `metaphone`** (pure-Python version in jellyfish `_jellyfish.py`, about 150 lines) to `metaphone.rs`, rule for rule.
- [ ] **Step 3: Port the rest of `phoneme.py`.**
  - Chinese characters → pinyin, first reading, no tone, via the `pinyin` crate's `to_pinyin().plain()`.
  - Port `_token_key`, `_PART` splitting, Levenshtein (a small DP), `_hits`, the choice order (score desc, then span length desc), the ASCII-only replace rule, `_scored_same` (via `normalize`/`tokenize` from Task 2), and `join_split_vocab`.
  - If golden cases differ only because of a polyphonic character, add that character to a small override map `PINYIN_OVERRIDES` that matches `pypinyin.lazy_pinyin`. Record the ruling.
- [ ] **Step 4: Run the tests.** Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): phonetic hotword matcher (port of asr-bench phoneme.py)`.

### Task 4: Struct output checks + streaming partial field

**Files:** create `check/output.rs`, `check/numbers.rs`, `tests/golden_output.rs`, `tests/partial.rs`.

**Interfaces — Produces:**
- `pub fn clean_output(raw: &str) -> String`
- `pub fn ratio_ok(src: &str, out: &str) -> bool` (`RATIO_RANGE` 0.4–1.8)
- `pub fn parse_struct(raw: &str) -> Result<StructParts{clean, structured, template, refs: Vec<Ref>}, ParseError>`
- `pub fn find_additions(clean: &str, structured: &str, known: &[String]) -> Vec<String>`
- `pub fn find_drops(clean: &str, structured: &str) -> Vec<String>`
- `pub fn partial_field(raw_so_far: &str, key: &str) -> Option<(String, bool /*closed*/)>`
- `pub struct Ref { source: RefSource /*Agent|Terminal|Git*/, text: String }`
- `pub fn postprocess_struct(text: &str, raw: &str, known: &[String], context: &ContextText) -> StructOut { clean, structured, template, refs, fallback: Option<Fallback>, additions, drops }`

- [ ] **Step 1: Write the failing tests.**
  - The golden cases for the five ported functions. `parse_struct` golden cases have no `refs`, so they expect an empty vec.
  - `partial_field`:
    - `partial_field(r#"{"clean":"加一个 \"x"#, "clean") == Some(("加一个 \"x".into(), false))`
    - `partial_field(r#"{"clean":"ok","structured":"#, "clean") == Some(("ok".into(), true))`
    - `partial_field("{", "clean") == None`
  - `refs`:
    - `postprocess_refs_kept_only_if_quoted_from_context`: a ref whose text is a substring of `context.agent` (after whitespace collapse) is kept; an invented one is dropped and does not trigger a fallback.
    - `context_names_count_as_known`: `find_additions` with `known` holding a context function name returns nothing for it.
    - `short_input_has_no_refs`: under 20 chars → `template == "none"`, `structured == clean`, `refs` empty.
  - Run: `cargo test -p vtext-core --test golden_output --test partial`. Expected: FAIL.
- [ ] **Step 2: Port `output.py`** (struct and numbers parts) and `postprocess_struct` from `llm.py:79-93`.
  - Keep the ordering of the fallbacks: `bad_json`, `empty`, `ratio`.
  - Add the refs filter after them.
  - `known` = vocab ∪ context names. The caller builds it.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): struct output checks, refs from context, partial JSON field`.

### Task 5: Struct prompt (s4 + context block) and output language

**Files:** create `prompt/s4/*.md` (texts copied verbatim from `asrbench/correct/prompts.py`: `_STRUCT_HEAD`, `_CLEAN_RULES`, `_STRUCT_RULES[zh|en]`, `_STRUCT_TAIL`, the 4 examples with zh/en answers), `prompt/struct_prompt.rs`, `prompt/schema.rs`, `prompt/lang.rs`, `tests/golden_prompt.rs`.

**Interfaces — Produces:**
- `pub fn build_struct_messages(text: &str, vocab: &[String], lang: Lang, ctx: Option<&PromptContext>) -> Vec<ChatMessage>`
- `pub struct PromptContext { agent_recent: String, terminal_tail: String, git_summary: String }`
- `pub fn struct_schema(strict: bool) -> serde_json::Value`, which adds `refs: array of {source: enum[agent,terminal,git], text: string}` to the s4 `{clean, structured, template}`.
- `pub fn resolve_output_lang(setting: &str, ui_langid: Option<u16>) -> Lang`
- `pub const PROMPT_VERSION: &str = "d1"`

- [ ] **Step 1: Write the failing tests.**
  - `golden_prompt_without_context`: with `ctx = None`, the messages equal the golden `build_struct_messages` output byte for byte.
  - `context_block_appended`: with a `PromptContext`, the system message equals the golden system message plus a context section. That section:
    - is `<context>` tagged;
    - says each `refs[].text` must be copied verbatim from it;
    - says "task/requirements use only the transcript";
    - says refs are for resolving 刚才/那个/第二个/那个报错 only.
  - The user message still contains `<transcript>`.
  - `golden_lang`: every `resolve_output_lang` case.
  - Run: `cargo test -p vtext-core --test golden_prompt`. Expected: FAIL.
- [ ] **Step 2: Implement.** The context section text is new. Write it in zh and en next to the s4 files (`prompt/s4/context_zh.md`, `context_en.md`).
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): s4 struct prompt port + context block (d1)`.

### Task 6: Redaction

**Files:** create `redact.rs`, `tests/redact.rs`.

**Interfaces — Produces:** `pub fn redact(text: &str) -> String`, which replaces secrets with `***`.

- [ ] **Step 1: Write the failing tests.**
  - `masks_known_secret_shapes`: each of the following is masked, and the surrounding text is kept:
    - `sk-proj-AbC…40chars`, `sk-…48`
    - `ghp_` + 36, `github_pat_…`
    - `AKIA` + 16
    - `xoxb-…`
    - `Authorization: Bearer eyJ…`
    - `password=hunter2`, `"api_key": "…"`, `OPENAI_API_KEY=…`
    - a `-----BEGIN … PRIVATE KEY-----` block
    - `postgres://u:p@host/db` → `postgres://***@host/db`
  - `keeps_code_names`: `password_field`, `token_count`, `api_key_env`, `def get_secret():`, and a 40-hex git SHA are unchanged.
  - Run: `cargo test -p vtext-core --test redact`. Expected: FAIL.
- [ ] **Step 2: Implement** with a fixed, ordered list of regexes.
  - `key=value` style matches only when the value is ≥ 6 chars and the key name ends in `password|passwd|secret|token|api_key|apikey`, followed by `=` or `:`.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): redact secrets before cloud calls`.

### Task 7: Context readers (Claude session, git, project vocab, terminal names)

**Files:** create `context/claude.rs`, `context/git.rs`, `context/project_vocab.rs`, `context/terminal.rs`, `context/vocab.rs`, `tests/context.rs`, and fixture repos built in tests with `git init` in a temp dir.

**Interfaces — Produces:**
- `pub fn read_claude_session(path: &Path, last_n: usize) -> SessionContext { files_touched, errors, last_reply, names, recent_turns: Vec<Turn{role, text}> }`
- `pub fn git_context(repo: &Path) -> GitContext { changed_files, functions, diff }`
- `pub fn extract_project_vocab(root: &Path, limit: usize /*150*/) -> Vec<String>`
- `pub fn terminal_names(log: &str) -> Vec<String>`
- `pub fn context_vocab(s: Option<&SessionContext>, g: Option<&GitContext>, terminal: &str, project: &[String]) -> Vec<String>`
  - Order: git files → session files → git functions → session names → terminal names → project vocab, deduplicated.
- `pub fn prompt_context(s, g, terminal) -> PromptContext`
  - Last 3 turns, each truncated to 1500 chars.
  - Last error, 3000 chars max.
  - Terminal tail, 60 lines max.
  - Git: changed files plus function names.

- [ ] **Step 1: Write the failing tests.**
  - The golden `read_claude_session`, `terminal_names` and `context_vocab` cases (project vocab empty there).
  - `truncated_last_line_is_ignored`: a JSONL whose last line is cut mid-object parses the earlier rows.
  - `git_context_changed_files_and_hunk_functions`: port of the asr-bench test.
  - `project_vocab_ranks_by_git_commit_time_and_skips_test_functions`:
    - files `a.py` (`def make_clip`, `def test_dot`) and `b.rs` (`fn hotkey_loop`), committed at different times;
    - the newest comes first, `test_dot` is absent, `test_rules.py` as a file name is present.
  - `prompt_context_truncates`.
  - Run: `cargo test -p vtext-core --test context`. Expected: FAIL.
- [ ] **Step 2: Port `asrbench/context.py` and `correct/project_vocab.py`.**
  - Python symbols use a regex (`^\s*(?:async\s+)?(?:def|class)\s+(\w+)`) instead of `ast`. Record the ruling: nested defs are included, which is acceptable.
  - Rust and TS use the existing asr-bench regexes.
  - Shell out to `git` exactly as Python does.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): session/git/project/terminal context readers`.

### Task 8: Agent events, Codex sessions, current session

**Files:** create `context/events.rs`, `context/codex.rs`, `context/current.rs`, `crates/vtext-hook/src/main.rs`, `tests/current.rs`.

**Interfaces — Produces:**
- The events file is `%LOCALAPPDATA%\vText\agent-events.jsonl`. Each line is `{agent:"claude"|"codex", kind:"session_start"|"user_prompt", session_id, transcript_path, cwd, ts}`.
- `pub fn append_event(path: &Path, e: &AgentEvent) -> io::Result<()>`. It appends in one write, and trims the file to its last 2000 lines when it exceeds 1 MB.
- `pub fn read_codex_session(path: &Path, last_n: usize) -> SessionContext`
- `pub fn list_sessions(events: &Path, codex_home: &Path, now: SystemTime) -> Vec<SessionRef{agent, session_id, transcript_path, cwd, last_user_ts, label}>`
  - Sorted by `last_user_ts` descending. Only the last 24 h count.
  - `label` = project folder name + the first user message (≤ 40 chars).
- `pub fn pick_current(sessions: &[SessionRef], manual: Option<(String /*session_id*/, SystemTime)>, now) -> Option<SessionRef>`. A manual pick wins if it is under 10 minutes old.
- The `vtext-hook` binary reads the Claude Code hook JSON from stdin, using `session_id`, `transcript_path`, `cwd` and `hook_event_name`. It maps `SessionStart` → `session_start` and `UserPromptSubmit` → `user_prompt`, calls `append_event`, and exits 0. It must never print to stdout, because that would inject text into the prompt.

- [ ] **Step 1: Write the failing tests.**
  - `two_sessions_same_cwd_picks_last_user_prompt`: session A has a user prompt at t=100; session B was created at t=50, with its transcript file modified at t=200 (agent busy). The pick must be A.
  - `manual_pick_wins_for_10_minutes`: the manual pick wins at 9 min and loses at 11 min.
  - `codex_session_user_messages_and_cwd`: a fixture rollout file with the Codex format, a first line `{"type":"session_meta","payload":{"id","cwd",…}}` followed by `response_item` message rows. The test checks the cwd, the last user message and `last_reply`.
    - The implementer must check this format against the current Codex CLI source or docs (Codex is not installed on this machine) and adjust the fixture to match. Record a ruling.
    - Codex has no hook, so its `last_user_ts` is the timestamp of its last user message row.
  - `hook_binary_appends_event`: run the built `vtext-hook` with stdin JSON and `VTEXT_EVENTS=<tmp file>`. Expect one line in the file, empty stdout and exit 0.
  - Run: `cargo test -p vtext-core --test current && cargo test -p vtext-hook`. Expected: FAIL.
- [ ] **Step 2: Implement.**
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat: agent events hook, codex reader, current-session pick`.

### Task 9: Claude Code hook installer

**Files:** create `hook_install.rs`, `tests/hook_install.rs`.

**Interfaces — Produces:**
- `pub fn install_hooks(settings_json: &Path, hook_exe: &Path) -> Result<()>`
- `pub fn uninstall_hooks(settings_json: &Path) -> Result<()>`
- `pub fn hooks_installed(settings_json: &Path, hook_exe: &Path) -> bool`
- The command string is the quoted absolute path to `vtext-hook.exe`, tagged with `# vtext` so it can be found again.

- [ ] **Step 1: Write the failing tests.**
  - `install_merges_without_touching_other_hooks`: existing `hooks.PreToolUse` entries and other top-level keys survive. Entries are added under `hooks.SessionStart` and `hooks.UserPromptSubmit` (`[{hooks:[{type:"command", command}]}]`).
  - `install_is_idempotent`: installing twice leaves one entry.
  - `uninstall_removes_only_ours`.
  - `missing_file_is_created`.
  - `backup_written_once`: `settings.json.vtext-backup`, written only if it doesn't exist yet.
  - Run: `cargo test -p vtext-core --test hook_install`. Expected: FAIL.
- [ ] **Step 2: Implement** with `serde_json::Value`. Preserve key order using the `preserve_order` feature.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): install/uninstall Claude Code hooks`.

### Task 10: HTTP clients (OpenAI ASR, llama-server ASR, streaming chat)

**Files:** create `client/openai_asr.rs`, `client/llama_asr.rs`, `client/sse.rs`, `client/chat_stream.rs`, `tests/clients.rs`.

**Interfaces — Produces:**
- `#[async_trait] pub trait Asr { async fn transcribe(&self, wav: &[u8], hotwords: &[String]) -> Result<String> }`
- `OpenAiAsr { base_url, api_key, model }` posts multipart to `/v1/audio/transcriptions` with `model`, `file` (`audio.wav`) and `prompt` = hotwords joined with `", "`, at most 60 words.
- `LlamaAsr { base_url }` posts to `/v1/chat/completions`:
  - the system message is the hotwords line, in the same format as `llamacpp_asr.py`;
  - the user content is `[{type:"input_audio", input_audio:{data: base64 wav, format:"wav"}}]`;
  - `temperature 0`;
  - the result goes through `strip_asr_prefix`.
- `#[async_trait] pub trait ChatStream { async fn stream(&self, messages, schema) -> Result<BoxStream<Result<String /*delta*/>>> }`
- `OpenAiChat { model, reasoning_effort }`:
  - `response_format: {type:"json_schema", json_schema:{name:"voice_prompt", strict:true, schema}}`;
  - `max_completion_tokens = max(384, 3 * text_chars)`;
  - `stream: true`.
- `LlamaChat`:
  - `response_format: {type:"json_object", schema}`;
  - `temperature 0`;
  - `max_tokens` = the same formula;
  - `chat_template_kwargs: {enable_thinking:false}`.
- `pub fn strip_asr_prefix(raw: &str) -> String`

- [ ] **Step 1: Write the failing tests** against a `mockito` server.
  - `openai_asr_sends_prompt_and_model`: match the multipart body for `gpt-4o-transcribe` and the hotword string.
  - `llama_asr_strips_prefix`: the server returns `language Chinese<asr_text>你好`, the result is `你好`.
  - `sse_deltas_in_order`: a body with 3 `data:` chunks, a usage chunk and `[DONE]` yields 3 deltas.
  - `openai_chat_body_shape`: the JSON body has `reasoning_effort:"none"`, strict schema, `max_completion_tokens`, and no `temperature`.
  - `http_error_is_err_with_status`: a 400 body is surfaced in the error message, with the API key not present.
  - Run: `cargo test -p vtext-core --test clients`. Expected: FAIL.
- [ ] **Step 2: Implement** with `reqwest` (rustls). Timeouts: ASR 30 s total; chat 20 s to the first byte and 10 s between chunks.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): OpenAI and llama-server clients with streaming`.

### Task 11: Pipeline

**Files:** create `pipeline.rs`, `tests/pipeline.rs` (fake `Asr`/`ChatStream`).

**Interfaces:**
- Consumes: Tasks 2–7 and 10.
- Produces:
  - `pub struct Utterance { wav: Vec<u8>, context: Option<CapturedContext>, lang: Lang, cloud: bool }`
  - `pub struct CapturedContext { session: Option<SessionContext>, git: Option<GitContext>, terminal: String, project_vocab: Vec<String>, label: String }`
  - `pub enum PipelineEvent { Transcript(String), CleanPartial(String), CleanDone(String), StructuredPartial(String), Done(StructOut), Failed(String) }`
  - `pub async fn run(u: Utterance, asr: &dyn Asr, llm: &dyn ChatStream, tx: mpsc::Sender<PipelineEvent>)`
- Flow:
  1. hotwords = `context_vocab(...)`;
  2. asr;
  3. `spoken_fix`;
  4. `HotwordMatcher(hotwords).apply`;
  5. `Transcript`;
  6. `build_struct_messages(text, candidates ∪ hotwords[..40], lang, prompt_context)`, where all context strings pass through `redact` if `cloud`;
  7. stream, emitting `CleanPartial` from `partial_field(raw, "clean")` and `CleanDone` when it is closed;
  8. `postprocess_struct`;
  9. `Done`.

- [ ] **Step 1: Write the failing tests.**
  - `happy_path_events_order`.
  - `stream_cut_mid_clean_falls_back_with_transcript`: the stream ends after `{"clean":"半句` → `Done` with `fallback == bad_json` and `clean ==` the transcript. No hang; the test has a 2 s timeout.
  - `cloud_redacts_context_but_local_does_not`: the fake `ChatStream` records the messages; `sk-proj-…` is in the terminal log.
  - `asr_error_emits_failed`.
  - `hotword_fixes_name_from_session`: the session names hold `sign_test_p`, the fake ASR returns `sign test p`, and `Transcript` contains `sign_test_p`.
  - Run: `cargo test -p vtext-core --test pipeline`. Expected: FAIL.
- [ ] **Step 2: Implement** with tokio.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(core): utterance pipeline with streaming events`.

### Task 12: Local runtime (hardware tier, llama-server, models, download)

**Files:** create `src-tauri/src/local/{hardware.rs, server.rs, models.rs, download.rs}` with unit tests in each.

**Interfaces — Produces:**
- `pub fn detect_tier(nvidia_smi_csv: Option<&str>) -> Tier { Gpu | Cpu }`
  - Parses `nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits`. Gpu if any card has ≥ 6144 MiB.
- `pub struct ModelSet { asr_gguf, asr_mmproj, llm_gguf, server_dir }`, from `models_for(tier, settings)`.
- `pub struct LlamaServer`:
  - `start(exe, args) -> Result<Self>` waits on `GET /health` == 200, polling every 200 ms for up to 120 s;
  - `base_url()`;
  - `Drop` kills the process.
  - Args are built by `asr_args(set, tier, port)` and `llm_args(set, tier, port)`, the same flags as asr-bench (`-c 4096 --no-webui -np 1 --host 127.0.0.1 --temp 0`, `-ngl 99|0`, `--mmproj`, `--no-mmproj-offload` on CPU, `--jinja` for the LLM).
- `pub async fn download(url, dest, sha256: Option<&str>, progress: impl Fn(u64, u64))`
  - Writes to `dest.part`, then renames it.
  - Resumes with `Range` if a `.part` file exists.
  - `file://` and plain paths are copied, so dev uses the local models.
- `pub fn license_accepted(settings) -> bool`, and recording the acceptance (timestamp plus license SHA-256).

- [ ] **Step 1: Write the failing tests.**
  - `tier_from_csv`: `"6144\n"` → Gpu, `"4096\n"` → Cpu, `None` → Cpu.
  - `args_cpu_have_no_offload`.
  - `download_copies_local_path_and_reports_progress`.
  - `download_resumes_partial` (mockito with `Range`).
  - `server_start_times_out_cleanly`: use a fake exe, a tiny Rust test bin that never serves, and a 1 s timeout; the result is `Err` and the process is gone.
  - Run: `cargo test -p vtext --lib local`. Expected: FAIL.
- [ ] **Step 2: Implement.**
  - The two servers (ASR, LLM) start lazily on the first local utterance. They stay resident until the app quits or the mode switches to cloud.
- [ ] **Step 3: Run the tests.** Expected: PASS.
- [ ] **Step 4: Commit** `feat(app): local tiers, llama-server manager, model download`.

### Task 13: Platform layer (Windows) + audio processing

**Files:** create `platform/mod.rs`, `platform/windows/*.rs`, `audio_proc.rs`.

**Interfaces — Produces** (traits in `platform/mod.rs`, Windows impls behind `#[cfg(windows)]`):
- `trait Recorder { fn start(&mut self) -> Result<()>; fn stop(&mut self) -> Result<Captured { samples: Vec<f32>, rate: u32, channels: u16 }>; fn level(&self) -> f32 }` (cpal default input, or the selected device by name)
- `trait Clipboard { fn set_text(&self, s: &str) -> Result<()> }` (arboard, 5 retries × 50 ms)
- `trait Focus { fn foreground(&self) -> WindowHandle; fn restore(&self, h: WindowHandle) }`
- `trait Credentials { fn get(&self) -> Result<Option<String>>; fn set(&self, key: &str) -> Result<()>; fn delete(&self) -> Result<()> }` (keyring, `vText`/`openai`)
- `fn ui_langid() -> Option<u16>` (`GetUserDefaultUILanguage`)
- `trait TerminalReader { fn foreground_terminal_text(&self, max_lines: usize) -> Option<String> }`
  - Windows Terminal only: the window class is `CASCADIA_HOSTING_WINDOW_CLASS`. Use UIA `TextPattern.DocumentRange.GetText`, keep the last N lines, and return `None` on any error.
- `audio_proc`: `to_mono_16k(c: &Captured) -> Vec<f32>` (linear resample), `trim_silence(s: &[f32], rate) -> &[f32]` (20 ms frames, RMS threshold = max(0.01, 3 × the 10th-percentile frame RMS), keep 150 ms padding), `encode_wav(s, 16000) -> Vec<u8>` (16-bit PCM), `too_short(s, rate) -> bool` (< 0.3 s of speech).

- [ ] **Step 1: Write the failing tests for `audio_proc`.**
  - `resample_48k_stereo_to_16k_mono_length`.
  - `trim_keeps_speech_with_padding`: synthetic silence + 1 s sine + silence → 1.3 s ± 20 ms.
  - `all_silence_is_too_short`.
  - `wav_header_valid` (decode with hound).
  - Run: `cargo test -p vtext --lib audio_proc`. Expected: FAIL.
- [ ] **Step 2: Implement `audio_proc` and the Windows platform impls.**
  - The platform impls get one `#[ignore]` manual smoke test each: `cargo test -p vtext --lib platform -- --ignored` records 2 s, sets the clipboard and reads the terminal.
- [ ] **Step 3: Run the tests.** Expected: the `audio_proc` tests PASS, and the ignored smoke tests pass when run manually on this machine.
- [ ] **Step 4: Commit** `feat(app): windows platform layer and audio processing`.

### Task 14: App wiring (settings, tray, hold-to-talk, capture, overlay IPC)

**Files:** create `src-tauri/src/{main.rs, app.rs, settings.rs, tray.rs, hotkey.rs, overlay.rs}`.

**Interfaces — Produces:**
- `Settings { mode: Cloud|Local, output_lang: "auto"|"zh"|"en", hotkey: String /*default "Ctrl+Alt+Space"*/, mic: Option<String>, model_urls: ModelUrls, license: Option<LicenseAcceptance>, onboarded: bool }`, stored at `%APPDATA%\vText\settings.json`.
- Tauri commands:
  - `get_settings`, `save_settings`
  - `set_api_key(key)`, which validates it with `GET /v1/models`
  - `has_api_key`
  - `install_claude_hooks`, `uninstall_claude_hooks`, `claude_hooks_status`
  - `list_sessions`, `pick_session(id)`
  - `choose(version: "structured"|"clean")`, `cancel`
  - `local_status`, `start_download`
- Events to the overlay: `listening{level}`, `session{label, agent}`, `pipeline{PipelineEvent}`, `copied`, `error{message}`.
- Hotkey flow (`tauri-plugin-global-shortcut`):
  - **On press:**
    - remember the foreground window;
    - cancel any running utterance;
    - start the recorder;
    - show the overlay in the listening state;
    - start the context capture in parallel: `pick_current`, then read the session, `git_context(cwd)`, project vocab (cached per cwd for 5 min), and the terminal text.
  - **On release:**
    - stop the recorder;
    - if it was too short, hide the overlay;
    - otherwise run the pipeline with the captured context (wait for it at most 300 ms past release; after that run without it).
  - **On `choose`:**
    - copy the chosen text, appending a `上下文` section for the structured version when there are refs;
    - restore focus;
    - emit `copied`;
    - hide the overlay after 600 ms.
  - The overlay window is borderless, always on top, transparent, and placed bottom-center of the active monitor. It takes focus while shown so Enter, Shift+Enter and Esc work.
- Tray menu: Settings, Install Claude Code hooks, Quit.

- [ ] **Step 1: Write the failing unit tests.**
  - `settings_roundtrip_and_defaults`.
  - `structured_copy_appends_context_section`: refs `[agent: "方案 2：用 channel 代替 Mutex"]` → the copied text ends with a section headed `上下文` (zh) / `Context` (en) and lines `- （来自 Agent 上一轮回复）方案 2：…`.
  - `clean_copy_has_no_context`.
  - Run: `cargo test -p vtext --lib`. Expected: FAIL.
- [ ] **Step 2: Implement.**
- [ ] **Step 3: Verify.**
  - `cargo test -p vtext --lib` must PASS.
  - Then `npm run tauri dev` and check by hand: hold the hotkey and speak, the overlay shows the session label and both versions; Enter copies and returns focus.
- [ ] **Step 4: Commit** `feat(app): hold-to-talk flow, context capture, overlay IPC`.

### Task 15: Frontend (overlay, settings, onboarding)

**Files:** create the `src/` files listed in File Structure, and `src/i18n.ts` (zh/en strings, with the language from `resolve_output_lang` via `get_settings`).

**Interfaces:** consumes the Task 14 commands and events.

- [ ] **Step 1: Build the Overlay.**
  - A top row shows the agent icon, session label and a ▾ to switch (`list_sessions` → `pick_session`, which re-runs the pipeline on the same audio).
  - The clean block streams `CleanPartial`.
  - The structured block streams `StructuredPartial`, with refs rendered as a separate muted "上下文" list.
  - The footer shows key hints `Enter 结构化 · Shift+Enter 清洗版 · Esc 放弃`.
  - The listening state shows a level bar.
  - On fallback, show only the clean version, with a small note.
- [ ] **Step 2: Build Settings.**
  - mode (cloud/local), with the local tier shown;
  - API key (masked input, a "验证" button);
  - output language;
  - hotkey (a capture field);
  - microphone;
  - Claude Code hooks install/uninstall with status;
  - model URLs (an advanced, collapsed section).
- [ ] **Step 3: Build Onboarding.**
  1. microphone test;
  2. choose cloud or local, which shows either the key form or the R2T2 license text (the full text) with an "同意并下载" button and download progress;
  3. install the hooks;
  4. try a recording.
- [ ] **Step 4: Verify.**
  - `npm run build` succeeds (TypeScript has no errors).
  - `npm run tauri dev`: walk through onboarding in both modes on this machine.
- [ ] **Step 5: Commit** `feat(ui): overlay, settings, onboarding`.

### Task 16: End-to-end check against asr-bench recordings

**Files:** create `crates/vtext-core/examples/run_clip.rs`, `docs/e2e-results.md`.

- [ ] **Step 1: Write `run_clip`.**
  - Usage: `run_clip --wav <file> --mode cloud|local [--session <jsonl>] [--repo <dir>]`.
  - It runs `pipeline::run` with real clients and prints the transcript, clean, structured, refs and timings (release → `CleanDone`, release → `Done`).
  - For `.m4a` input, convert first with the ffmpeg already in `E:\项目\工具\bin` if present. Otherwise use asr-bench's WAVs.
- [ ] **Step 2: Run it.**
  - Run it on the 12 session clips (`asr-bench/ab-data-session/clips`), using each run's recorded session from `asr-bench/results/session-7ecb6bd/sXX-B` and a worktree of asr-bench at `7ecb6bd` as `--repo`. Use both modes.
  - Compute name recall with the task names in `ab-data-session/setup/sXX/task.md`.
  - Expected:
    - the cloud recall is ≥ 0.9, matching asr-bench's B at 28/30;
    - the local GPU tier has clean in ≤ 1.5 s p50 on this RTX 3060.
- [ ] **Step 3: Write `docs/e2e-results.md`** with the table. Commit `test: end-to-end check on session recordings`.

---

## Self-review notes

- **Spec coverage:**
  - The usage flow is covered by Tasks 14 and 15.
  - Current-session recognition (hook, Codex, user-side events, manual pick, label) is covered by Tasks 8, 9 and 15.
  - What gets read (session, git, project, terminal, captured in parallel) is covered by Tasks 7, 13 and 14.
  - Pipeline: ASR in Task 10; rules and matcher in Tasks 2 and 3; LLM and context in Tasks 5 and 11; fidelity checks and refs in Task 4.
  - The rest:

    | Spec item | Task |
    |---|---|
    | Local hardware tiers | 12 |
    | Cloud privacy (redaction) | 6, 11 |
    | Settings | 14, 15 |
    | First launch | 15 |
    | Licence and download | 12, 15 |
    | Platform layer for Mac | 13 |
    | Done criteria | 16 |

  - The spec's non-goals (GitHub release, Mac, auto-paste, personal dictionary) have no task, deliberately.
- **Deferred to implementer, with a ruling:**
  - the Codex rollout format (Task 8);
  - pinyin polyphone overrides (Task 3);
  - the Python symbol regex instead of `ast` (Task 7).
