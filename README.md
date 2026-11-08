# vText

vText is a Windows desktop app (Tauri 2) that turns your voice into a clean, structured prompt for coding agents such as Claude Code and Codex. Hold a hotkey, speak, pick a version, and paste. It can use OpenAI in the cloud or local models through llama-server.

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
| Settings | `%APPDATA%\vText\settings.json` | — |
| Hook copy (`vtext-hook.exe`) | `%LOCALAPPDATA%\vText\bin` | Settings → Storage locations, or the onboarding "Choose storage locations" step (before downloading). Changing it re-registers existing Claude Code hooks. |
| Downloaded models | `%LOCALAPPDATA%\vText\models` | Same place. Nothing is moved automatically: if the old folder has models you choose "keep old location" or "re-download". |
| `llama-server` | Dev path by default | Settings → Advanced (`model_urls.server_dir`). |

No folder chosen yet and the default models folder does not exist? Dev runs fall back to the validated files under `E:\项目\工具\models` and Settings shows "Dev models folder". vText starts with Windows by default (Settings → Start with Windows) and lives in the tray; closing a window asks once whether to quit or hide.
