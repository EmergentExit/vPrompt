# vText

Windows-first Tauri 2 desktop app: hold a key, speak, get a prompt for coding agents.
Layout: `crates/vtext-core` (pure logic), `crates/vtext-hook` (Claude Code hook binary), `src-tauri` (app), `src/` (React UI).

## Commands

- Rust tests: `cargo test --workspace`
- Frontend build: `npm run build`
- Debug app build: `npm run tauri build -- --debug --no-bundle`
- Claude Code hook sidecar: `npm run build:hook` (run automatically by `tauri dev` / `tauri build`; plain cargo builds get an empty placeholder in `src-tauri/binaries/`)

## Toolchain (Windows, Git Bash)

Rust lives on E:. In every shell:

```
export RUSTUP_HOME='E:\rust\rustup' CARGO_HOME='E:\rust\cargo' PATH="/e/rust/cargo/bin:$PATH"
```

MSVC Build Tools are at `E:\BuildTools` (cargo finds them automatically). Use npm (no pnpm).

## Rules

- `asr-bench` (E:\项目\vText\asr-bench) is the read-only reference. Never modify it.
- Golden files in `crates/vtext-core/tests/golden/` are regenerated only via `tools/export_golden.py`. Never hand-edit them.
- Never commit models (`*.gguf`), binaries, API keys or `.env` files.
- The API key lives only in Windows Credential Manager; never write it to settings, logs or crash output.
- Code comments in English; user-facing UI text in zh and en.
- OS-specific code goes behind the `platform` traits.

## Data locations

- Settings: `%APPDATA%\vText\settings.json` (unchanged; `VTEXT_SETTINGS` overrides in dev/tests).
- Hook copy: `%LOCALAPPDATA%\vText\bin\vtext-hook.exe`, or `settings.hook_dir`. Changing it stages the binary and re-registers existing Claude hooks atomically (old registration kept on failure).
- Models: `%LOCALAPPDATA%\vText\models`, or `settings.models_dir`. Dev fallback to `E:\项目\工具\models` when the default folder is absent. A folder change never moves files: keep-old or re-download is asked.
- Both are chosen in Settings → Storage locations and in onboarding step 4, with the native folder picker. `llama-server` stays `model_urls.server_dir` (Advanced).
- Tests must never touch the real `C:\Users\Adaptation\.claude\settings.json`; use temp copies.
