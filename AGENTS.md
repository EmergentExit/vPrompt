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

### macOS

- Rust via rustup in `~/.cargo` (`. ~/.cargo/env`); `gh`, node and `llama-server` live in `~/.local/bin` (add it to `PATH`). No Homebrew on the Intel dev Mac.
- Run `tools/macos/create-dev-cert.sh` once per machine to create the "vPrompt Dev" signing identity (keeps Accessibility/Microphone grants across rebuilds).
- llama-server ships in the app: `tools/macos/fetch-llama.sh` (run by `build-app.sh`) puts the pinned official llama.cpp build into `src-tauri/llama/{arm64,x86_64}` (gitignored, signed). Lookup: Settings folder > bundled > Homebrew/PATH.
- Model defaults on macOS are public URLs: R2T2 from the `EmergentExit/vPrompt-models` release `r2t2-gguf-v1`, LLMs from Hugging Face (hf-mirror.com fallback), SHA-256 checked.
- Build: `tools/macos/build-app.sh [--universal] [--release]` (universal = x86_64 + arm64 `.app` and `.dmg`). Manual CI: `.github/workflows/macos.yml` (Apple Silicon tests + `--smoke-exit`). Tester guide: `docs/macos-testers.md`.
- Live runs set both `CLAUDE_CONFIG_DIR` and `VPROMPT_SETTINGS` to temp paths.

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
- macOS data root: `~/Library/Application Support/vPrompt` (`settings.json`, `models/`, `bin/` for the hook, `logs/app.log`, `agent-events.jsonl`).
- macOS autostart: LaunchAgent plist `~/Library/LaunchAgents/vPrompt.plist`.
- macOS API key: Keychain, service `vPrompt`, account `openai`.
