# vPrompt macOS Port Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** vPrompt runs on macOS (Intel and Apple Silicon, universal build) with the same features as the Windows build, without changing Windows behaviour.

**Architecture:** A `platform::macos` module mirrors `platform::windows` and implements every platform trait with `objc2` crates (AX, CGEvent, NSPasteboard, NSWorkspace, Metal). Shared code changes only where a Windows-only assumption leaks out (env-var paths, `.exe` names, five direct `platform::windows::…` calls); each such change keeps Windows output identical. Signing uses one fixed self-signed identity so TCC permissions survive rebuilds.

**Tech Stack:** Rust 2024, Tauri 2, objc2 0.6.5 + objc2-* 0.3.2 (same versions already in `Cargo.lock`), keyring 3 `apple-native`, React/TypeScript, bash + `security`/`openssl`/`codesign`.

**Spec:** `docs/superpowers/specs/2026-11-24-macos-port-design.md`

## Global Constraints

- All macOS code is behind `#[cfg(target_os = "macos")]`; Windows code paths and their outputs stay byte-identical. Windows is verified by the user on the Windows machine at each phase boundary (this machine cannot build `x86_64-pc-windows-msvc`: `ring` needs MSVC).
- Data root on macOS: `~/Library/Application Support/vPrompt` (settings, models, `bin/`, `logs/`, `agent-events.jsonl`). Windows: unchanged `%APPDATA%\vPrompt` / `%LOCALAPPDATA%\vPrompt`.
- Signing identity name: `vPrompt Dev`. `hardenedRuntime: false`. Bundle id stays `dev.vprompt.app`.
- Default hotkeys unchanged: `Ctrl+Shift+Space` (dictation), `Ctrl+Alt+R` (reply). On Mac they are displayed as `⌃⇧Space`, `⌃⌥R`.
- User-facing text in zh and en; code comments in English. No window titles, message text, clipboard content or API keys in logs.
- Tests never touch the real `~/.claude/settings.json` (temp dirs / `VPROMPT_SETTINGS`); keychain tests use service `vPrompt-test`.
- Live smoke tests: synthetic keys only into a TextEdit window this session opened, verified frontmost right before every key event. Never send any input to Teams.
- Commit messages: no `Co-Authored-By` line. Work on `feat/macos`; push only that branch; never touch `main`. No `--force`, `reset --hard`, `branch -D`.
- Ask the user before running any third-party code downloaded from the internet (crates/npm packages locked in the repo are fine).
- After every task: `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on this Mac.

## Review Focus

1. **Accessibility permission missing or revoked** (first run, after a re-sign with a different identity, or user turned it off): hotkey still opens the overlay; paste reports `no_permission` with the ⌘V hint; templates fall back by process name; nothing panics. → tests in Task 8 (`paste_without_permission_reports_no_permission`) and Task 7 (`window_info_without_ax_has_empty_title`).
2. **Secure Input on** (password field, Terminal "Secure Keyboard Entry"): no synthetic Cmd+V is posted; outcome `secure_input`. → Task 8 `secure_input_blocks_paste`.
3. **Target app quit or another app came to front between choose and paste:** `not_foreground`, nothing typed anywhere. → Task 8 `target_gone_reports_not_foreground`.
4. **Clipboard holding multiple items / large files / non-text types** when the reply assistant falls back to Cmd+C: original clipboard is restored exactly or left untouched if too large. → Task 9 `snapshot_over_limit_is_err_and_clipboard_untouched`, `multi_item_roundtrip`.
5. **App killed with `kill -9` while llama-server runs:** server dies within 3 s; stale pids from a previous crash are cleaned only if the exe path is llama-server. → Task 12 `child_dies_when_app_is_killed`, `stale_pid_with_other_exe_is_left_alone`.

---

## File map

Created:
- `crates/vprompt-core/src/paths.rs` — platform data roots and home dir.
- `src-tauri/src/platform/audio.rs` — moved from `platform/windows/audio.rs` (cpal is cross-platform).
- `src-tauri/src/platform/macos/{mod,ax,permissions,focus,keys,clipboard_store,credentials,ui_lang,autostart,dialog,watchdog,terminal_ax,chat_ax,metal}.rs`
- `src-tauri/src/platform/macos/smoke.rs` — `#[ignore]` live probes.
- `src-tauri/Info.plist` — merged by Tauri into the bundle.
- `tools/macos/create-dev-cert.sh`, `tools/macos/build-app.sh`
- `src/platform.ts` — `isMac()`, `keyLabel()`, `pasteKey()`.
- `.github/workflows/macos.yml` — manual-only.
- `docs/macos-testers.md` — zh + en install/test guide.

Modified (main points):
- `src-tauri/Cargo.toml`, `crates/vprompt-core/src/lib.rs`, `crates/vprompt-core/src/context/events.rs`, `crates/vprompt-core/src/hook_install.rs` (test only), `crates/vprompt-core/src/template/detect.rs`
- `src-tauri/src/platform/mod.rs`, `platform/windows/mod.rs`, `app.rs`, `lib.rs`, `main.rs`, `settings.rs`, `logging.rs`, `capture.rs`, `migrate.rs`, `hookbin.rs`, `overlay.rs`, `local/{hardware,server,models}.rs`, `backend.rs`
- `src-tauri/tauri.conf.json`, `tools/build-hook.mjs`
- `src/i18n.ts`, `src/ipc.ts`, `src/overlay/Overlay.tsx`, `src/onboarding/Onboarding.tsx`, `src/settings/{Settings,HotkeyField,LocalPanel}.tsx`

---

## Phase 1 — builds and starts on macOS

### Task 1: Per-target dependencies; core tests green on Mac

**Files:**
- Modify: `src-tauri/Cargo.toml`
- Modify: `crates/vprompt-core/src/hook_install.rs` (test `reregister_moves_hooks_to_the_new_folder`)
- Move: `src-tauri/src/platform/windows/audio.rs` → `src-tauri/src/platform/audio.rs`

**Interfaces:**
- Produces: `crate::platform::audio::CpalRecorder::new(device_name: Option<String>) -> CpalRecorder` (unchanged type, new path).

- [ ] **Step 1: Run the failing core test**

Run: `cargo test -p vprompt-core hook_install::tests::reregister_moves_hooks_to_the_new_folder`
Expected: FAIL — `/var/folders/…` contains `old`.

- [ ] **Step 2: Fix the assertion** — replace `assert!(!raw.contains("old"), …)` with `assert!(!raw.contains(&old.display().to_string()), "{raw}")` (keep `raw.contains("new")` → change to `raw.contains(&new.display().to_string())`; the JSON escapes backslashes on Windows, so compare against `serde_json::to_string(&old.display().to_string())` trimmed of quotes). Re-run Step 1 command → PASS.

- [ ] **Step 3: Split dependencies.** In `src-tauri/Cargo.toml`: move `windows = …` to `[target.'cfg(windows)'.dependencies]` together with `keyring = { version = "3", features = ["windows-native"] }`; add

```toml
[target.'cfg(target_os = "macos")'.dependencies]
keyring = { version = "3", features = ["apple-native"] }
objc2 = "0.6.5"
objc2-foundation = "0.3.2"
objc2-app-kit = "0.3.2"
objc2-core-foundation = "0.3.2"
objc2-core-graphics = "0.3.2"
objc2-application-services = "0.3.2"
objc2-metal = "0.3.2"
objc2-av-foundation = "0.3.2"
libc = "0.2"
```

Enable only the features each task needs (objc2-* crates are feature-gated per class); add them in the task that uses them.

- [ ] **Step 4: Move the recorder.** `git mv src-tauri/src/platform/windows/audio.rs src-tauri/src/platform/audio.rs`; `pub mod audio;` in `platform/mod.rs` (no cfg); remove it from `windows/mod.rs`; update `app.rs:1077` and the `recorder_records_2s` smoke test import to `crate::platform::audio::CpalRecorder`.

- [ ] **Step 5: Verify**

Run: `cargo test -p vprompt-core && cargo build -p vprompt-hook`
Expected: all pass (122 passed, 1 ignored).

- [ ] **Step 6: Commit** — `git commit -m "build: per-target platform deps; cross-platform recorder; path-independent hook test"`

### Task 2: `paths` — data roots without APPDATA

**Files:**
- Create: `crates/vprompt-core/src/paths.rs`; `pub mod paths;` in `crates/vprompt-core/src/lib.rs`
- Modify: `crates/vprompt-core/src/context/events.rs:93`, `context/current.rs:164`, `src-tauri/src/settings.rs:354`, `logging.rs:58,71`, `app.rs:181,522`, `capture.rs:151`, `local/server.rs:105`, `backend.rs` (callers of `default_models_dir_in`/`resolve_models_dir` that read `LOCALAPPDATA`)

**Interfaces:**
- Produces (in `vprompt_core::paths`):
  - `pub fn local_data_base() -> Option<PathBuf>` — Windows: `var_os("LOCALAPPDATA").map(PathBuf::from)` (exactly today's expression); macOS: `mac_support_from(var_os("HOME"))`.
  - `pub fn roaming_data_base() -> Option<PathBuf>` — Windows: `var_os("APPDATA")` as today; macOS: same as `local_data_base()`.
  - `pub fn home_dir() -> Option<PathBuf>` — `USERPROFILE`, else `HOME` (non-empty).
  - `pub fn mac_support_from(home: Option<OsString>) -> Option<PathBuf>` — `<home>/Library/Application Support`; None for None/empty.
- Callers keep their existing `.join("vPrompt")…` and `*_from(...)` pure functions; only the env read is replaced.

- [ ] **Step 1: Write failing tests** in `paths.rs`:

```rust
#[test]
fn mac_support_is_under_library() {
    assert_eq!(mac_support_from(Some("/Users/u".into())), Some(PathBuf::from("/Users/u/Library/Application Support")));
    assert_eq!(mac_support_from(Some("".into())), None);
    assert_eq!(mac_support_from(None), None);
}
#[cfg(target_os = "macos")]
#[test]
fn mac_settings_and_events_share_the_vprompt_folder() {
    let base = local_data_base().unwrap();
    assert!(base.ends_with("Library/Application Support"));
    assert_eq!(roaming_data_base(), Some(base));
}
```

and in `events.rs`: `events_path_from(None, mac_support_from(Some("/Users/u".into())).map(Into::into))` == `/Users/u/Library/Application Support/vPrompt/agent-events.jsonl`.

- [ ] **Step 2: Run** `cargo test -p vprompt-core paths` → FAIL (module missing).
- [ ] **Step 3: Implement `paths.rs`** and replace each env read listed under Files with the matching `paths::` call (`LOCALAPPDATA` → `local_data_base()`, `APPDATA` → `roaming_data_base()`, `USERPROFILE` → `home_dir()`). `logging.rs` `TEMP` fallback becomes `std::env::temp_dir()` on non-Windows only (`#[cfg]`), Windows keeps `var_os("TEMP")`. Update doc comments to mention both platforms. `lib.rs:30` expect message → `"vPrompt state (data folder must be resolvable)"`.
- [ ] **Step 4: Run** `cargo test --workspace` → the new tests pass; no existing test changes.
- [ ] **Step 5: Commit** — `feat(core): platform data roots (macOS: ~/Library/Application Support)`

### Task 3: macOS platform skeleton; app compiles and reaches the tray

**Files:**
- Create: `src-tauri/src/platform/macos/mod.rs` (+ empty-stub files listed below, each with one struct)
- Modify: `src-tauri/src/platform/mod.rs`, `app.rs:72,250,1019,1120`, `migrate.rs:194-198`, `main.rs`, `lib.rs`

**Interfaces:**
- Produces:
  - `platform::macos::default_platform() -> Platform` with `MacClipboard`(arboard), `MacFocus`, `MacCredentials`, `MacTerminalReader`, `MacChatReader`, `MacClipboardStore`, `MacKeys` — stubs return the trait's safe default (`foreground()` → `WindowHandle(0)`, `read_chat` → None, `snapshot` → `Err`, `sequence` → 0, `send_copy` no-op, credentials → `Ok(None)` / `Err("not implemented")`).
  - `platform::Platform` gains `pub focus_for_selection: Box<dyn Focus + Send + Sync>` (Windows: `WinFocus`; Mac: `MacFocus`) — replaces the direct `WinFocus` at `app.rs:1120`.
  - `platform::autostart_entry(name: &str) -> (Option<String>, bool)` — Windows: `windows::autostart::entry`; Mac: `macos::autostart::entry` (stub `(None, false)` until Task 11).
  - `platform::ask_close(app_window: &tauri::WebviewWindow<R>, lang: Lang) -> Option<(CloseChoice, bool)>` — Windows wraps the existing `windows::dialog::ask_close(win.hwnd()…)`; Mac stub returns None until Task 11. Generic over `R: tauri::Runtime`.
  - `platform::is_own_window(app: &AppHandle<R>, h: WindowHandle) -> bool` — Windows: today's `hwnd()` comparison moved here verbatim; Mac: `h.pid() == std::process::id()` (helper from Task 7; stub compares `h.0 as u32` low bits).
- Consumes: `paths` (Task 2), `platform::audio` (Task 1).

- [ ] **Step 1: Run** `cargo check -p vprompt` → FAIL with the 5 errors (app.rs 72, 250, 1019, 1072/1077, 1120).
- [ ] **Step 2: Implement the skeleton and the four `platform::` entry points**; route the 5 call sites through them. `migrate::run()` stays `#[cfg(windows)] run_platform();` (Mac: nothing). `ui_langid`/`tie_child_to_app`/`child_tied_to_app` keep their non-Windows fallback for now.
- [ ] **Step 3: Run** `cargo check -p vprompt && cargo test --workspace`. Triage each test failure: a test asserting Windows-only facts (backslash paths, `.exe` names, `MZ`, `.cmd` scripts) gets `#[cfg(windows)]` **only if** it tests Windows-specific behaviour; otherwise make the assertion platform-neutral with `Path` joins. List every gated test in the commit body.
- [ ] **Step 4: Live start.** `VPROMPT_SETTINGS=$(mktemp -d)/settings.json cargo run -p vprompt` in a background shell; wait 15 s; check `~/Library/Application Support/vPrompt/logs/app.log` has a startup line and no `panic`; tray icon visible (screenshot); stop it.
- [ ] **Step 5: Commit** — `feat(macos): platform skeleton; app builds and starts on macOS`

### Task 4: Hook binary on macOS

**Files:**
- Modify: `src-tauri/src/hookbin.rs`, `tools/build-hook.mjs`

**Interfaces:**
- Produces: `hookbin::SIDECAR_EXE`/`CARGO_EXE`/`INSTALLED_EXE` become `cfg`-selected consts (Windows unchanged; Mac `vprompt-claude-hook`, `vprompt-hook`, `vprompt-hook`); `pub fn is_exe(p: &Path) -> bool` (Windows: `MZ` as today; Mac: Mach-O magic `cf fa ed fe` / `fe ed fa cf` / `ca fe ba be` and `mode & 0o111 != 0`).
- Copy sets mode `0o755` on Mac.

- [ ] **Step 1: Write failing tests** (`#[cfg(target_os = "macos")]`): `macho_and_fat_headers_count_as_exe` (write files with each magic + 200 bytes, chmod 755 → true; same without exec bit → false; `MZ` → false); `installed_hook_path_with_spaces_is_quoted_in_settings` (install into `<tmp>/Application Support/vPrompt/bin`, assert the settings command is `"\"<path>\" # vprompt"` and `hooks_installed` is true); `copied_hook_is_executable`.
- [ ] **Step 2: Run** `cargo test -p vprompt hookbin` → FAIL.
- [ ] **Step 3: Implement.** In `build-hook.mjs`: when `TAURI_ENV_TARGET_TRIPLE === "universal-apple-darwin"`, build `--target x86_64-apple-darwin` and `--target aarch64-apple-darwin`, then `lipo -create -output binaries/vprompt-claude-hook-universal-apple-darwin <x86> <arm>`.
- [ ] **Step 4: Run** `cargo test -p vprompt hookbin` → PASS; `node tools/build-hook.mjs` → `src-tauri/binaries/vprompt-claude-hook-x86_64-apple-darwin` exists, `file` says Mach-O.
- [ ] **Step 5: Commit** — `feat(macos): hook binary names, Mach-O check, universal sidecar`

## Phase 2 — signed .app

### Task 5: Fixed self-signed identity, bundle config, smoke flag

**Files:**
- Create: `tools/macos/create-dev-cert.sh`, `tools/macos/build-app.sh`, `src-tauri/Info.plist`
- Modify: `src-tauri/tauri.conf.json`, `src-tauri/src/lib.rs`, `src-tauri/src/main.rs`

**Interfaces:**
- Produces: `create-dev-cert.sh` (idempotent; exits 0 with "already present" when `security find-identity -v -p codesigning` lists `vPrompt Dev`); `build-app.sh [--universal] [--release]` → runs `npm run tauri build -- [--debug] --bundles app[,dmg] [--target universal-apple-darwin]`, then prints `codesign -dv --verbose=4` summary and `lipo -info` of the main binary.
- `--smoke-exit` CLI flag: app starts normally, then after `setup` completes logs `smoke: ready` and exits 0 after 3 s.
- `Info.plist`: `NSMicrophoneUsageDescription` = `vPrompt 需要麦克风来把你说的话转成文字。/ vPrompt uses the microphone to turn your speech into text.`, `LSUIElement` = true.
- `tauri.conf.json` → `bundle.macOS = { "signingIdentity": "vPrompt Dev", "hardenedRuntime": false, "minimumSystemVersion": "13.0" }`.
- `lib.rs` setup (macOS): `app.set_activation_policy(tauri::ActivationPolicy::Accessory)`.
- `tray.rs` (macOS): tray icon built with `.icon_as_template(true)` from a monochrome 22 pt PNG (`icons/tray-template.png` + `@2x`, created from the existing icon's silhouette), so it follows light/dark menu bars.

- [ ] **Step 1: Write the cert script.** openssl req (RSA 2048, 3650 days, CN `vPrompt Dev`, `extendedKeyUsage=critical,codeSigning`, `keyUsage=critical,digitalSignature`) → p12 (with a random one-time password piped, never echoed) → `security import … -k ~/Library/Keychains/login.keychain-db -T /usr/bin/codesign` → `security add-trusted-cert -p codeSign -k login.keychain-db cert.pem`. Back up p12 to `~/Documents/vPrompt-signing/vPrompt-Dev.p12` (mode 600) and print the password **to a file next to it** (mode 600), not to stdout. Delete temp files.
- [ ] **Step 2: User runs it.** The user runs `bash tools/macos/create-dev-cert.sh` in the Terminal panel (it asks for their login password). Verify: `security find-identity -v -p codesigning` lists `vPrompt Dev`.
- [ ] **Step 3: Unit test for `--smoke-exit` parsing**: `smoke_exit_flag_is_recognised` (`app::smoke_exit_requested(&["vprompt", "--smoke-exit"])` true; `--autostart` alone false). Run → FAIL, implement `pub fn smoke_exit_requested(args: &[impl AsRef<str>]) -> bool`, run → PASS.
- [ ] **Step 4: Build and inspect.** `bash tools/macos/build-app.sh` → `codesign -dv` shows `Authority=vPrompt Dev`, `Identifier=dev.vprompt.app`; `plutil -p …/Info.plist` shows both keys; `.app/Contents/MacOS/` contains `vprompt` and `vprompt-claude-hook`.
- [ ] **Step 5: Smoke.** `open -W "…/vPrompt.app" --args --smoke-exit` exits 0; log has `smoke: ready`, no `panic`; no Dock icon while running (screenshot).
- [ ] **Step 6: Rebuild check.** Change nothing, rebuild, `codesign -d -r-` designated requirement is identical across both builds (save first output to scratch and diff).
- [ ] **Step 7: Commit** — `feat(macos): fixed dev signing identity, Info.plist, accessory app, --smoke-exit`

## Phase 3 — focus, paste, permissions

### Task 6: AX helpers and permission guidance

**Files:**
- Create: `platform/macos/ax.rs`, `platform/macos/permissions.rs`
- Modify: `app.rs` (commands), `lib.rs` (register), `src/ipc.ts`, `src/onboarding/Onboarding.tsx`, `src/settings/Settings.tsx`, `src/i18n.ts`

**Interfaces:**
- Produces (`ax.rs`, all return None on any AX error, never panic):
  - `pub fn app_element(pid: i32) -> AxElement`; `pub fn focused_window(app: &AxElement) -> Option<AxElement>`; `pub fn string_attr(el: &AxElement, attr: &str) -> Option<String>`; `pub fn children(el: &AxElement) -> Vec<AxElement>`; `pub fn window_id(win: &AxElement) -> Option<u32>` (via `_AXUIElementGetWindow`, declared `extern "C"`); `pub fn set_messaging_timeout(el: &AxElement, secs: f32)` (applied 0.5 s on every app element).
  - `AxElement` = newtype over `CFRetained<AXUIElement>`.
- Produces (`permissions.rs`):
  - `pub enum MicAccess { Granted, Denied, NotDetermined }`; `pub fn mic_access() -> MicAccess` (`AVCaptureDevice::authorizationStatusForMediaType(AVMediaTypeAudio)`).
  - `pub fn accessibility_trusted() -> bool` (`AXIsProcessTrusted`); `pub fn prompt_accessibility()` (`AXIsProcessTrustedWithOptions` with prompt = true, then open `x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility`); `pub fn open_mic_settings()` (`…?Privacy_Microphone`).
- Tauri commands (all platforms; Windows returns `granted`/true and no-ops): `permissions_status() -> PermissionsStatus { platform: "macos"|"windows", accessibility: bool, microphone: "granted"|"denied"|"not_determined" }`, `request_accessibility()`, `open_microphone_settings()`.
- UI: onboarding gets an "允许辅助功能 / Allow Accessibility" step on macOS only (before the hotkey step), polling `permissions_status` every 1 s, auto-advancing when `accessibility` is true, with a Skip button. Settings shows a banner when either permission is missing (macOS only). Copy:
  - zh: `vPrompt 需要“辅助功能”权限，才能读取窗口标题、把文字粘贴回原窗口。` / button `打开系统设置` / skip `先跳过（不会自动粘贴）`
  - en: `vPrompt needs Accessibility permission to read window titles and paste text back into your window.` / `Open System Settings` / `Skip for now (no auto-paste)`
  - mic denied zh: `麦克风权限被关闭了，请在系统设置里打开。` en: `Microphone access is off. Turn it on in System Settings.`

- [ ] **Step 1: Failing test** `permissions_status_serializes` (Rust, all platforms): JSON of a `PermissionsStatus` equals `{"platform":"macos","accessibility":false,"microphone":"not_determined"}`. Run → FAIL.
- [ ] **Step 2: Implement** ax.rs, permissions.rs, commands, UI.
- [ ] **Step 3: Run** `cargo test --workspace && npm run build` → PASS.
- [ ] **Step 4: Live.** Build signed .app (Task 5 script), launch with a temp `VPROMPT_SETTINGS`, onboarding shows the step; `permissions_status` reports `accessibility:false`. Ask the user to tick vPrompt in System Settings → Accessibility; the step auto-advances. Rebuild + relaunch: still `accessibility:true` (proves the fixed identity works).
- [ ] **Step 5: Commit** — `feat(macos): accessibility/microphone permission checks and onboarding step`

### Task 7: MacFocus — foreground, window info, restore

**Files:**
- Create: `platform/macos/focus.rs`
- Modify: `platform/mod.rs` (WindowHandle helpers), `platform/macos/smoke.rs`

**Interfaces:**
- Produces on `WindowHandle` (macOS only): `pub fn mac(pid: u32, window_id: u32) -> Self` (`((window_id as u64) << 32 | pid as u64) as isize`), `pub fn pid(self) -> u32`, `pub fn window_id(self) -> u32`.
- `MacFocus` implements `Focus`: `foreground`, `window_info` (process = `executableURL.lastPathComponent`, title = AX focused-window `AXTitle`, empty when not trusted), `restore` (spec §Focus: `activateWithOptions(empty)`, AX raise of the matching `window_id`, un-minimize first).
- For tests: `pub(crate) trait MacSys { fn frontmost_pid(&self) -> Option<u32>; fn ax_trusted(&self) -> bool; fn secure_input(&self) -> bool; fn modifiers_down(&self) -> bool; fn post_cmd_key(&self, keycode: u16) -> bool; fn sleep(&self, d: Duration); }` with `RealSys` (implemented here for the first two, the rest in Task 8) and a `FakeSys` in tests.

- [ ] **Step 1: Failing tests**: `handle_roundtrips_pid_and_window` (`WindowHandle::mac(4242, 77)` → `pid()==4242`, `window_id()==77`; `mac(u32::MAX, u32::MAX)` round-trips); `window_info_without_ax_has_empty_title` (fake: not trusted → `title` empty, process filled); `zero_handle_has_no_info`.
- [ ] **Step 2: Run** `cargo test -p vprompt platform::macos::focus` → FAIL.
- [ ] **Step 3: Implement.** Split `window_info` into `fn info_from(process: Option<String>, title: Option<String>) -> WindowInfo` (pure, tested) + system calls.
- [ ] **Step 4: Run** tests → PASS. Live `#[ignore]` probes in `smoke.rs`: `focus_roundtrip` (open TextEdit via `open -a TextEdit`, read foreground, activate Finder, `restore(h)`, assert TextEdit frontmost again) and `window_info_of_foreground` (prints process and title char count only). Run with `cargo test -p vprompt -- --ignored --nocapture focus_roundtrip window_info_of_foreground`.
- [ ] **Step 5: Commit** — `feat(macos): MacFocus foreground/window_info/restore`

### Task 8: Paste (Cmd+V), Keys (Cmd+C), new PasteOutcome variants

**Files:**
- Modify: `platform/macos/focus.rs`, create `platform/macos/keys.rs`, modify `overlay.rs:73-81`, `src/ipc.ts:38`, `src/i18n.ts`, `src/overlay/Overlay.tsx:362-368`, create `src/platform.ts`

**Interfaces:**
- `PasteOutcome` gains `SecureInput` and `NoPermission` (serde `secure_input`, `no_permission`). Windows never returns them.
- `pub(crate) fn paste_with(sys: &dyn MacSys, target_pid: u32) -> PasteOutcome` — order: wait ≤300 ms for `frontmost_pid == target` else `NotForeground`; `!ax_trusted` → `NoPermission`; `secure_input` → `SecureInput`; wait ≤500 ms for `!modifiers_down` else `KeysHeld`; re-check frontmost else `NotForeground`; `post_cmd_key(9)` false → `NoPermission`; → `Pasted`.
- `RealSys`: `IsSecureEventInputEnabled()` (Carbon, `extern "C"`), `CGEventSourceFlagsState(HIDSystemState)` masked with Command|Control|Alternate|Shift, `CGEventCreateKeyboardEvent` ×4 with `kCGEventFlagMaskCommand` on the V/C events, `CGEventPost(kCGHIDEventTap)`.
- `MacKeys`: `release_modifiers(max)` (wait, then post key-up for each still-down modifier: keycodes 55 cmd, 59 ctrl, 58 option, 56 shift), `send_copy()` → `post_cmd_key(8)`.
- `src/platform.ts`: `export const isMac: () => boolean` (`navigator.userAgent.includes("Mac OS X")`), `export function keyLabel(hotkey: string): string` (Mac: `Ctrl`→`⌃`, `Alt`→`⌥`, `Shift`→`⇧`, `Super`/`Cmd`→`⌘`, joined without `+`, e.g. `Ctrl+Shift+Space` → `⌃⇧Space`; others unchanged), `export const pasteKey = () => (isMac() ? "⌘V" : "Ctrl+V")`.
- i18n: the three existing `pasted*` strings and the two new ones use `{key}` instead of `Ctrl+V`, replaced with `pasteKey()` at render; new strings exactly as in the spec (§PasteOutcome 调整).

- [ ] **Step 1: Failing tests** (Rust, macOS): `pastes_when_front_and_clear` (→ `Pasted`, fake recorded one `post_cmd_key(9)`); `target_gone_reports_not_foreground` (frontmost stays other pid → `NotForeground`, no key posted); `paste_without_permission_reports_no_permission`; `secure_input_blocks_paste` (no key posted); `held_modifiers_report_keys_held` (modifiers down for 600 ms → `KeysHeld`, no key); `modifiers_released_in_time_still_paste` (down for 200 ms → `Pasted`). Rust all-platform: `paste_outcome_serializes_new_variants` (`serde_json::to_string(&PasteOutcome::SecureInput)` == `"\"secure_input\""`, `NoPermission` → `"\"no_permission\""`). The frontend has no test runner: `keyLabel`/`pasteKey` are checked live in Step 5 (status line shows `⌘V`, settings show `⌃⇧Space`).
- [ ] **Step 2: Run** `cargo test -p vprompt paste` → FAIL.
- [ ] **Step 3: Implement**; `MacFocus::paste_into(h)` = `paste_with(&RealSys, h.pid())`.
- [ ] **Step 4: Run** tests → PASS; `npm run build` → PASS. Live `#[ignore]` `paste_into_textedit` in `smoke.rs`: opens a new TextEdit document via `osascript -e 'tell application "TextEdit" to make new document'`, records its pid, sets clipboard to `vPrompt paste probe 粘贴测试`, asserts TextEdit is frontmost (by pid) **immediately before** `paste_into`, then reads the document text back via AppleScript and asserts equality; closes the document without saving.
- [ ] **Step 5: Full-flow smoke** (signed .app, Accessibility granted): TextEdit in front → hotkey → picker shows → choose `plain` → hold Space 2 s (VM mic permitting; otherwise use `VPROMPT_IT_WAV` replay if the flow supports it, else note "mic not available in VM") → Enter → text appears in TextEdit; log shows `paste: pasted`. Before each synthetic key, confirm TextEdit frontmost.
- [ ] **Step 6: Commit** — `feat(macos): Cmd+V paste with secure-input/permission outcomes; Cmd+C keys`

### Task 9: ClipboardStore on NSPasteboard

**Files:**
- Create: `platform/macos/clipboard_store.rs`
- Modify: `platform/mod.rs:88-92` (`ClipFormat`), `selection.rs` tests only if the alias requires it

**Interfaces:**
- `platform::ClipFormat`: `#[cfg(windows)] pub type ClipFormat = u32;` `#[cfg(target_os = "macos")] #[derive(Debug, Clone, PartialEq, Eq)] pub struct ClipFormat { pub item: u32, pub uti: String }`. `ClipboardSnapshot { pub formats: Vec<(ClipFormat, Vec<u8>)> }`. Windows code compiles unchanged.
- `MAX_SNAPSHOT_BYTES` moves to `platform/mod.rs` (same value as Windows) and both impls use it.
- `MacClipboardStore` per spec; all pasteboard calls on whichever thread calls (NSPasteboard is thread-safe for these calls).
- Internals split for tests: `pub(crate) fn snapshot_from(items: Vec<Vec<(String, Vec<u8>)>>, max: usize) -> Result<ClipboardSnapshot>` and `pub(crate) fn items_of(s: &ClipboardSnapshot) -> Vec<Vec<(String, Vec<u8>)>>`.

- [ ] **Step 1: Failing tests**: `multi_item_roundtrip` (2 items × 2 types through `snapshot_from` → `items_of` equals input, order kept); `snapshot_over_limit_is_err_and_clipboard_untouched` (total bytes = max+1 → Err); `empty_pasteboard_gives_empty_snapshot`. Make the existing `selection.rs` fake compile on Mac (its `text_fmt` builds a `ClipFormat` via a cfg'd helper `fn text_format() -> ClipFormat`).
- [ ] **Step 2: Run** → FAIL. **Step 3: Implement.** **Step 4: Run** → PASS.
- [ ] **Step 5: Live** `#[ignore]` `real_clipboard_roundtrip` (snapshot, overwrite with test text, restore, compare snapshot equality) and `selection_copy_from_textedit` (TextEdit doc with known text, select all via AppleScript, verify frontmost, `copy_selection` returns the text, clipboard restored). Then reply-assistant smoke: TextEdit with a pasted sample message selected → Ctrl+Option+R → overlay shows analysis (cloud or local per settings); clipboard afterwards equals what it was before.
- [ ] **Step 6: Commit** — `feat(macos): NSPasteboard snapshot/restore; selection fallback works`

## Phase 4 — system integration

### Task 10: Credentials and UI language

**Files:** create `platform/macos/credentials.rs`, `platform/macos/ui_lang.rs`; modify `platform/mod.rs` (`ui_langid` macOS branch)

**Interfaces:**
- `MacCredentials { service: String }` with `Default` = service `vPrompt`, `with_service(&str)`; account name identical to `WinCredentials` (read it from `windows/credentials.rs` and share as a `const` in `platform/mod.rs`).
- `pub fn langid_from_tag(tag: &str) -> Option<u16>` (pure): `zh*`→0x04, `en*`→0x09, `ja`→0x11, `ko`→0x12, `de`→0x07, `fr`→0x0C, `es`→0x0A, others None. `ui_langid()` = first of `NSLocale.preferredLanguages` through it.

- [ ] **Step 1: Failing tests**: `langid_from_tag` cases (`zh-Hans-CN`→4, `en-GB`→9, `ja-JP`→0x11, `xx`→None). **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5: Live** `#[ignore]` `credentials_roundtrip_test_service` (service `vPrompt-test`; set/get/delete with value `dummy-secret`, prints only "ok") and `ui_langid_reports`.
- [ ] **Step 6: Commit** — `feat(macos): keychain credentials and UI language`

### Task 11: Autostart entry and close dialog

**Files:** create `platform/macos/autostart.rs`, `platform/macos/dialog.rs`; modify `platform/mod.rs` (route `autostart_entry`, `ask_close`)

**Interfaces:**
- `pub fn entry_from_plist(plist_xml: Option<&str>) -> Option<String>` (pure: `ProgramArguments` joined with spaces, same shape as the plugin's `"<exe> --autostart"`); `entry(name)` reads `~/Library/LaunchAgents/<name>.plist` (plugin's file name — confirm by reading `tauri-plugin-autostart`'s macOS source in `~/.cargo/registry`) and returns `(entry_from_plist(..), false)`.
- `ask_close` (macOS): `NSAlert` on the main thread (`app.run_on_main_thread` + channel), message/informative text and buttons from the same zh/en strings the Windows dialog uses (`windows/dialog.rs`), `showsSuppressionButton = true` with the "remember" label; buttons map Hide→`CloseChoice::Hide`, Quit→`CloseChoice::Quit`, Cancel→None.

- [ ] **Step 1: Failing tests**: `plist_program_arguments_become_entry` (sample plist with `/Applications/vPrompt.app/Contents/MacOS/vprompt` + `--autostart` → `Some("/Applications/vPrompt.app/Contents/MacOS/vprompt --autostart")`); `missing_or_bad_plist_is_none`; existing `autostart_fix` tests unchanged.
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5: Live**: release build (`build-app.sh --release`) launched once registers the plist; `plutil -p` shows the right path; move the .app copy to another folder, relaunch → path rewritten (log `autostart: entry pointed at another exe; rewritten`). Remove the plist afterwards with `launchctl bootout gui/$(id -u)/<label>` (only if loaded) and `rm` — this is our own test artefact. Close-dialog: click the settings window close button → alert appears; choose Hide with "remember" → `settings.json` (temp) records it.
- [ ] **Step 6: Commit** — `feat(macos): LaunchAgent autostart repair and NSAlert close dialog`

### Task 12: Child processes die with the app (watchdog)

**Files:** create `platform/macos/watchdog.rs`; modify `main.rs`, `platform/mod.rs` (`tie_child_to_app`, `child_tied_to_app` macOS branches), `local/server.rs` (pid file)

**Interfaces:**
- `main.rs`: before `vprompt_lib::run()`, `if let Some(code) = vprompt_lib::watchdog_main(std::env::args()) { std::process::exit(code) }`.
- `pub fn watchdog_main(args) -> Option<i32>` — Some only for `--watchdog <app_pid> <child_pid>`; registers `EVFILT_PROC`/`NOTE_EXIT` for both pids via `libc::kqueue`; app exit → `SIGTERM` child, wait ≤2 s, `SIGKILL`; child exit → return 0. If either pid is already gone at start, act immediately.
- `tie_to_app(child) -> Result<()>`: spawns `current_exe() --watchdog <getpid> <child.id()>` (stdin/out null), keeps the watchdog `Child` in a global `Mutex<HashMap<u32 /*child pid*/, Child>>`; `child_tied_to_app` = entry exists and `try_wait()` is `Ok(None)`.
- Pid file `data_dir/llama-server.pids` (one pid per line): `pub fn record_pid(pid: u32)`, `pub fn forget_pid(pid: u32)`, `pub fn reap_stale(is_llama: &dyn Fn(u32) -> bool, kill: &dyn Fn(u32))` (called once at startup; `is_llama` checks `proc_pidpath` file name == `llama-server`).

- [ ] **Step 1: Failing tests**: `child_dies_when_app_is_killed` (test spawns a fake "app" = `sleep 30`, a fake child = `sleep 30`, runs `watchdog_main` logic in a thread, `kill -9` the fake app, assert child gone within 3 s); `watchdog_exits_when_child_exits`; `stale_pid_with_other_exe_is_left_alone` (`reap_stale` with `is_llama` false → `kill` not called, pid removed from file); `stale_llama_pid_is_killed`.
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5: Live**: with `~/.local/bin/llama-server` as `server_dir` and a small GGUF from the dev models folder (if none is present on this Mac, skip and note it), start local mode, `kill -9` the vPrompt pid, `pgrep llama-server` empty within 3 s.
- [ ] **Step 6: Commit** — `feat(macos): kqueue watchdog ties llama-server to the app`

## Phase 5 — context, templates, local tier, overlay

### Task 13: Terminal reader (Terminal.app, iTerm2)

**Files:** create `platform/macos/terminal_ax.rs`; move `last_lines` from `windows/terminal_uia.rs` to `platform/mod.rs` as `pub(crate) fn last_lines(text: &str, max_lines: usize) -> String` (Windows calls the shared one; body unchanged)

**Interfaces:**
- `MacTerminalReader` implements `TerminalReader`. Supported bundle ids: `com.apple.Terminal`, `com.googlecode.iterm2`. AX path: depth-first (≤ 2000 nodes) for the first `AXTextArea` under the target window; text = `AXValue`. Fallback AppleScript with a 1 s timeout (spawn `osascript`, kill on timeout): Terminal `tell application "Terminal" to get contents of selected tab of front window`; iTerm2 `tell application "iTerm2" to get contents of current session of current window`.
- `pub(crate) fn pick_text(ax: Option<String>, script: impl FnOnce() -> Option<String>) -> Option<String>` (pure ordering: non-empty AX wins, else script).

- [ ] **Step 1: Failing tests**: `ax_text_wins_over_script` (script closure must not be called); `empty_ax_falls_back_to_script`; `unsupported_bundle_is_none`; `last_lines_keeps_tail` (moved test).
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5: Live** `#[ignore]` `terminal_text_of_foreground` (open Terminal.app with `echo vprompt-terminal-probe`, read, assert the marker is in the last 20 lines; prints only the char count). iTerm2 is not installed on this Mac — note as not tested.
- [ ] **Step 6: Commit** — `feat(macos): terminal text via AX with AppleScript fallback`

### Task 14: Mac process names, template probe, hotkey labels

**Files:** modify `crates/vprompt-core/src/template/detect.rs`; `platform/macos/smoke.rs`; `src/settings/HotkeyField.tsx`, `src/settings/Settings.tsx`, `src/onboarding/Onboarding.tsx`, `src/i18n.ts` (hotkey copy uses `keyLabel`)

**Interfaces:**
- `AGENT_PROCESSES` += `terminal, iterm2, electron, ghostty, kitty, xcode` (others already present); `EMAIL_PROCESSES` += `microsoft outlook`; `TEAMS_PROCESSES` += `msteams, microsoft teams`; `BROWSERS` += `google chrome, microsoft edge, brave browser, safari`. `norm_process` unchanged (it already lowercases and strips `.exe`).

- [ ] **Step 1: Failing tests** in `detect.rs`: `mac_process_names_detect` (`Terminal`→agent, `iTerm2`→agent, `Code`→agent, `Cursor`→agent, `Microsoft Outlook`→email, `MSTeams`→teams, `Microsoft Teams`→teams, `TextEdit`→plain); `mac_browser_titles_without_suffix` (`("Google Chrome","Inbox (3) - me@gmail.com - Gmail")`→email, `("Safari","CS 101 Q&A | Piazza")`→piazza, `("Arc","(2) Feed | LinkedIn")`→linkedin, `("Microsoft Edge","Chat | General | Microsoft Teams")`→teams, `("Safari","Mail merge tutorial")`→plain).
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS (all existing goldens untouched).
- [ ] **Step 5: Live probe** `#[ignore]` `template_probe_running_apps`: for each `NSWorkspace.runningApplications` with a regular activation policy, print executable name, bundle id, detected template (no titles). Run with VS Code / Safari / TextEdit / Terminal open (whatever is installed); if VS Code's executable is not `electron`, remove `electron` from the list in the same commit.
- [ ] **Step 6: UI**: hotkey fields, onboarding help text and the "reset to default" buttons display `keyLabel(...)`; stored values stay `Ctrl+Shift+Space`/`Ctrl+Alt+R`. `npm run build` → PASS.
- [ ] **Step 7: Commit** — `feat: macOS app names for template detection; Mac key symbols in UI`

### Task 15: Local tier from Metal; finding llama-server

**Files:** create `platform/macos/metal.rs`; modify `local/hardware.rs` (`current_tier`, `vram_mib_now` macOS branch), `local/models.rs` / `backend.rs` (server lookup), `src/settings/LocalPanel.tsx`, `src/i18n.ts`

**Interfaces:**
- `pub struct MetalInfo { pub unified_memory: bool, pub recommended_max_working_set: u64 /*bytes*/ }`; `pub fn metal_info() -> Option<MetalInfo>` (`MTLCreateSystemDefaultDevice`).
- `pub fn vram_from_metal(info: Option<MetalInfo>) -> u64` in `hardware.rs` (pure, all platforms): None or `!unified_memory` → 0; else bytes / 1 MiB. macOS `vram_mib_now()` = `vram_from_metal(metal_info())`; `current_tier()` = `best_tier(vram_mib_now())`. Thresholds unchanged (7680 / 4096).
- `pub fn find_llama_server(configured: Option<&str>, candidates: &[PathBuf], path_env: Option<OsString>) -> Option<PathBuf>` (pure): configured dir wins (unchanged behaviour); else first existing file among candidates (`/opt/homebrew/bin/llama-server`, `/usr/local/bin/llama-server`, `~/.local/bin/llama-server`), else first `llama-server` in `PATH`. Windows passes no candidates → behaviour unchanged.
- LocalPanel shows the resolved server path, and on macOS when none is found: zh `本地模式需要 llama.cpp：在终端运行 brew install llama.cpp` / en `Local mode needs llama.cpp: run brew install llama.cpp in Terminal`.

- [ ] **Step 1: Failing tests**: `metal_unified_16g_is_gpu` (16 GiB working set 10.7 GiB → `Tier::Gpu`), `metal_unified_8g_is_gpu_small` (5.3 GiB → `GpuSmall`), `metal_discrete_is_cpu` (unified false → 0 → `Cpu`), `no_metal_is_cpu`; `configured_server_dir_wins`, `homebrew_candidate_found`, `path_lookup_used_last`, `nothing_found_is_none`.
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5: Live**: on this VM `metal_info()` is None → settings show the CPU tier; `find_llama_server` resolves `~/.local/bin/llama-server`.
- [ ] **Step 6: Commit** — `feat(macos): Metal/unified-memory tier and llama-server lookup`

### Task 16: Overlay window behaviour on macOS

**Files:** modify `overlay.rs:334-385` (`show_overlay_sized`, hide path)

**Interfaces:**
- macOS only, inside `show_overlay_sized`: on first show set the NSWindow `collectionBehavior` to `canJoinAllSpaces | fullScreenAuxiliary | stationary` and level `NSFloatingWindowLevel` (via `w.ns_window()`); when `focus == true`, call `NSApplication::sharedApplication().activate()` (macOS 14+) / `activateIgnoringOtherApps(true)` (13) before `w.set_focus()`.
- After `hide_overlay`, if no other vPrompt window is visible, call `NSApp.hide(None)` so the previous app stays active.

- [ ] **Step 1: Failing test**: none feasible in unit tests (window server); add the pure helper `fn should_hide_app(visible_labels: &[&str]) -> bool` (true when empty) with test `app_hides_when_no_window_visible`. FAIL → implement → PASS.
- [ ] **Step 2: Live** (signed .app, TextEdit in front, verified frontmost before each key): hotkey → overlay visible and focused (Space starts listening: log `record start`); Esc → TextEdit frontmost again; repeat in a full-screen TextEdit window (overlay shows on top). If `activate` does not give focus on macOS 15, stop and report to the user before switching to the NSPanel fallback (spec §浮窗).
- [ ] **Step 3: Commit** — `feat(macos): overlay on all spaces, focus on pick, give focus back`

## Phase 6 — Teams probe, universal build, CI, testers

### Task 17: Teams AX probe and read_chat skeleton

**Files:** create `platform/macos/chat_ax.rs`

**Interfaces:**
- `pub(crate) fn ax_to_nodes(root: &AxElement, max: usize) -> Option<Vec<vprompt_core::reply::conversation::UiaNode>>` — maps AX role → control type, `AXDescription`/`AXValue` → name, `AXDOMClassList` joined → class, `AXDOMIdentifier` → automation id; None when the walk hits `max` (same rule as `chat_uia::flatten`).
- `MacChatReader::read_chat(h)` = only when bundle id is `com.microsoft.teams2`: find the node whose DOM id is `chat-pane-list`, `ax_to_nodes`, `snapshot_from_tree`; any miss → None (selection fallback).
- `#[ignore]` `teams_ax_probe`: finds the running Teams by bundle id, prints node count and a histogram of roles/class names (no names/values), never focuses Teams and never sends input.

- [ ] **Step 1: Failing tests** using an in-memory tree trait like `chat_uia::Tree`: `missing_list_is_none`, `cut_off_walk_is_none`.
- [ ] **Step 2** FAIL → **Step 3** implement → **Step 4** PASS.
- [ ] **Step 5:** Teams is not installed here: the probe is documented in `docs/macos-testers.md` as an optional step for a tester; not run by us.
- [ ] **Step 6: Commit** — `feat(macos): Teams AX reader skeleton and read-only probe`

### Task 18: Universal build, manual CI, tester guide

**Files:** create `.github/workflows/macos.yml`, `docs/macos-testers.md`; modify `tools/macos/build-app.sh`, `AGENTS.md` (macOS toolchain + data locations section)

**Interfaces:**
- Workflow: `on: workflow_dispatch` only; job `test` on `macos-latest`, `timeout-minutes: 20`, `Swatinem/rust-cache@v2` (ask the user before adding any third-party action — offer `actions/cache@v4` (GitHub-owned) as the default), steps: checkout, `rustup toolchain install stable`, `npm ci`, `npm run build`, `cargo test --workspace`, then `cargo build -p vprompt && ./target/debug/vprompt --smoke-exit` with `VPROMPT_SETTINGS=$RUNNER_TEMP/settings.json`, fail if the log contains `panic`.
- `build-app.sh --universal --release` → `.dmg` under `target/universal-apple-darwin/release/bundle/dmg/`; prints `lipo -info` showing `x86_64 arm64`.
- `docs/macos-testers.md` (zh then en): download → open dmg → drag to Applications → first open blocked → System Settings → Privacy & Security → Open Anyway → grant Microphone and Accessibility → test checklist (hotkey in TextEdit, each template, ⌘V paste, Secure Input case in a password field, reply assistant with a selected message, local mode after `brew install llama.cpp` and the tier shown in Settings) → send `~/Library/Application Support/vPrompt/logs/app.log`. Mentions that updates signed with the same certificate keep permissions.

- [ ] **Step 1:** `bash tools/macos/build-app.sh --universal --release` → `lipo -info` lists `x86_64 arm64` for both `vprompt` and `vprompt-claude-hook`; `codesign -dv` shows `vPrompt Dev`.
- [ ] **Step 2:** Install the universal .dmg on this Mac, launch, Accessibility still granted (same identity), full-flow smoke from Task 8 Step 5 passes.
- [ ] **Step 3:** Commit workflow + docs. Push `feat/macos`. Ask the user before triggering the workflow (it spends free minutes); after it runs, `gh run view --log-failed` on failure.
- [ ] **Step 4: Commit** — `ci: manual macOS test workflow; universal build; tester guide`

## Phase boundaries — Windows check (user)

After Task 4, Task 9, Task 12 and Task 18: push `feat/macos` and ask the user to run on Windows:

```
git pull && cargo test --workspace -j2 && npm run build && npm run tauri build -- --debug --no-bundle
```

plus one dictation into Notepad and one reply-assistant run. Do not start the next phase until the user reports the result (or tells us to continue).
