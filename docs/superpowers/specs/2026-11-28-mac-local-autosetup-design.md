# macOS: local mode sets itself up after install

## Intent

A tester downloads the dmg, installs it and gets a working local mode without
installing anything else: the app picks the setup for the Mac, downloads the
models and starts them.

## Decisions

- Sources, sha256 pins, the mirror fallback and the downloaded llama-server
  runtime are the ones in `2026-11-29-local-mode-for-everyone-design.md`
  (chosen 2026-11-29 over this doc's first version).
- **Onboarding.** On a Mac's first run the mode defaults to local. The R2T2
  license still needs one click ("Accept and download").
- **Start right away.** After a successful download, and when onboarding
  finishes in local mode with all files present, the models are started and
  warmed at once instead of on the next launch or the first dictation.
- Debug-only `--probe-autosetup` runs that flow through the same commands and
  logs timings.

## Approaches considered

- Bundle llama.cpp in the app and host the R2T2 GGUF in our own public GitHub
  release (this doc's first version): dropped. The official
  `netease-youdao/Confucius4-R2T2-GGUF` makes re-hosting unnecessary (and the
  upload from the dev Mac ran at about 20 KB/s), and one runtime download path
  for both platforms is simpler than a macOS-only bundle.

## Not covered

- Apple Silicon (Metal) tiers are not run on a real device here (Intel VM).
