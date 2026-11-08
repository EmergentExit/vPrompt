# vPrompt

Windows-first Tauri 2 desktop app: hold a key, speak, get a prompt for coding agents.
Layout: `crates/vprompt-core` (pure logic), `crates/vprompt-hook` (Claude Code hook binary), `src-tauri` (app), `src/` (React UI).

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
- Golden files in `crates/vprompt-core/tests/golden/` are regenerated only via `tools/export_golden.py`. Never hand-edit them.
- Never commit models (`*.gguf`), binaries, API keys or `.env` files.
- The API key lives only in Windows Credential Manager; never write it to settings, logs or crash output.
- Code comments in English; user-facing UI text in zh and en.
- OS-specific code goes behind the `platform` traits.

## Data locations

- Settings: `%APPDATA%\vPrompt\settings.json` (`VPROMPT_SETTINGS` overrides in dev/tests; the old `VTEXT_SETTINGS` is still read for one release).
- Migration: on startup (`src-tauri/src/migrate.rs`) the old `vText` settings/model paths, Credential Manager entry and autostart value are moved to the new names; best-effort, idempotent, never blocks startup. Model files are renamed on the same volume only and never copied.
- Hook: invisible. `hook_install::ensure_installed` copies/repairs the hook in `%LOCALAPPDATA%\vPrompt\bin` and registers it on every start; failures are logged and non-fatal. No hook UI; `uninstall_hooks` stays for a future uninstaller/tests.
- Models: `%LOCALAPPDATA%\vPrompt\models`, or `settings.models_dir`. Dev fallback to `E:\项目\工具\models` when the default folder is absent. A folder change never moves files: keep-old or re-download is asked.
- Local setup: `settings.local_tier_pref` (`auto|gpu|gpu_small|cpu`), gated by VRAM (7680/4096 MiB); unrunnable prefs fall back and log.
- Lifecycle log: `%LOCALAPPDATA%\vPrompt\logs\app.log`, rotate 2 MB, 3 files; panic hook + exit reasons.
- Tests must never touch the real `C:\Users\Adaptation\.claude\settings.json`; use temp copies.
