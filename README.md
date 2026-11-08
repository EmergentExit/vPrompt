# vPrompt

vPrompt is a Windows desktop app (Tauri 2) that turns your voice into a clean, structured prompt for coding agents such as Claude Code and Codex. Hold a hotkey, speak, pick a version, and paste. It can use OpenAI in the cloud or local models through llama-server.

## Development

```
npm install
npm run tauri dev                              # run the app
cargo test --workspace                         # Rust tests
npm run build                                  # frontend build
npm run tauri build -- --debug --no-bundle     # debug exe
```

Rust env on this machine: see `AGENTS.md`.

## Data locations

| What | Default | How to change |
| --- | --- | --- |
| Settings | `%APPDATA%\vPrompt\settings.json` | — |
| Hook copy (`vprompt-hook.exe`) | `%LOCALAPPDATA%\vPrompt\bin` | Installed silently on first launch and re-checked on every start; there is no UI. Failures are logged and never block the app. |
| Downloaded models | `%LOCALAPPDATA%\vPrompt\models` | Onboarding "Choose the models folder" step or Settings → Models location. Nothing is moved automatically: if the old folder has models you choose "keep old location" or "re-download". |
| Lifecycle log | `%LOCALAPPDATA%\vPrompt\logs\app.log` | Settings → Open log folder (falls back to `%TEMP%\vPrompt\app.log`). |
| `llama-server` | Dev path by default | Settings → Advanced (`model_urls.server_dir`). |

Upgrading from vText: on first launch the old settings file, API key and autostart entry are migrated to the new names automatically (best effort; the old settings file is kept as `settings.json.migrated`). Model files are only renamed when they are on the same volume; otherwise they stay where they are and the stored path is kept.

Local mode offers three setups (GPU full, GPU low memory, standard) gated by detected VRAM; the best runnable one is preselected. No folder chosen yet and the default models folder does not exist? Dev runs fall back to the validated files under `E:\项目\工具\models` and Settings shows "Dev models folder". vPrompt starts with Windows by default (Settings → Start with Windows) and lives in the tray; closing a window hides it (the first close asks, with Hide as the default).
