# macOS: local mode sets itself up after install

## Intent

A tester downloads the dmg, installs it and gets a working local mode without
installing anything else: the app picks the setup for the Mac, downloads the
models and starts them.

## Decisions (approved 2026-11-28)

- **llama-server ships in the app.** `tools/macos/fetch-llama.sh` puts the
  official llama.cpp b12681 builds (arm64 with Metal, x64 CPU; SHA-256 pinned,
  MIT) into `src-tauri/llama/{arm64,x86_64}`, signs them with "vPrompt Dev";
  `tauri.macos.conf.json` bundles them as `Contents/Resources/llama`. Lookup:
  Settings folder > bundled > Homebrew/PATH. Minimum macOS becomes 13.3 (what
  the llama.cpp build needs).
- **Public model sources.** The R2T2 GGUF conversion is attached to release
  `r2t2-gguf-v1` of the public repo `EmergentExit/vPrompt-models`, with the
  NetEase Youdao license and the statement clause 4.1a requires. The cleanup
  LLMs come from the unsloth Hugging Face repos; on failure the same path on
  hf-mirror.com is tried. Every known file is SHA-256 checked. Hugging Face was
  the first choice for R2T2, but there is no account; GitHub was chosen instead.
- **Onboarding.** On a Mac's first run the mode defaults to local. The R2T2
  license still needs one click ("Accept and download"), as the license
  requires. After the download, and when onboarding finishes in local mode with
  all files present, the models are started and warmed at once.
- Settings saved by older builds with Windows dev paths (`E:\...`) are replaced
  by the public defaults on load (macOS only).

## Approaches considered

- Homebrew (`brew install llama.cpp`): the previous state; testers without
  Homebrew are stuck.
- Download llama-server at run time: one more network dependency and running
  downloaded code outside the signed bundle.
- Bundle it (chosen): about 9 MB per architecture, signed with the app.

## Not covered

- Windows defaults stay the dev paths.
- Apple Silicon (Metal) tiers are not run on a real device here (Intel VM).
