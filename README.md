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
