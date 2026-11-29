#!/bin/bash
# Usage: tools/macos/build-app.sh [--universal] [--release]
# Builds vPrompt.app (signed with the "vPrompt Dev" identity from tauri.conf.json).
set -euo pipefail
cd "$(dirname "$0")/../.."
. "$HOME/.cargo/env" 2>/dev/null || true
export PATH="$HOME/.local/bin:$PATH"

ARGS=(--bundles app)
DEBUG=(--debug)
SUB=debug
TARGET=""
for a in "$@"; do
  case "$a" in
    --universal) ARGS=(--bundles app,dmg --target universal-apple-darwin); TARGET=universal-apple-darwin ;;
    --release) DEBUG=(); SUB=release ;;
    *) echo "unknown option: $a" >&2; exit 2 ;;
  esac
done

# llama-server ships inside the app (Contents/Resources/llama/<arch>).
tools/macos/fetch-llama.sh

npm run tauri build -- ${DEBUG[@]+"${DEBUG[@]}"} "${ARGS[@]}"

TD="${CARGO_TARGET_DIR:-target}"
APP="$TD/${TARGET:+$TARGET/}$SUB/bundle/macos/vPrompt.app"
echo "App: $PWD/$APP"
codesign -dv --verbose=4 "$APP" 2>&1 | grep -E "Identifier|Authority|Signature|TeamIdentifier" || true
lipo -info "$APP/Contents/MacOS/vprompt"
lipo -info "$APP/Contents/MacOS/vprompt-claude-hook"
for a in arm64 x86_64; do
  lipo -info "$APP/Contents/Resources/llama/$a/llama-server"
done
codesign --verify --deep --strict "$APP" && echo "codesign: deep verify ok"
ls "$TD/${TARGET:+$TARGET/}$SUB/bundle/dmg/" 2>/dev/null || true
