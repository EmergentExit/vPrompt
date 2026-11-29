#!/bin/bash
# Usage: tools/macos/fetch-llama.sh
# Puts the official llama.cpp macOS builds (pinned version, SHA-256 checked) into
# src-tauri/llama/{arm64,x86_64}/: llama-server, the dylibs it loads and the
# LICENSE (MIT). Each Mach-O file is signed with the "vPrompt Dev" identity so
# the app bundle that ships them verifies. Run by build-app.sh; idempotent.
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=b12681
SHA_arm64=7d1e633ba29c9c2171149ef5b8e9d0e4c13d3599388d7883169369c18f2e9c23
SHA_x64=1e1afbe507aaaf080ba97a1afe2913657fc0e84510b49a3d764cc33326d4bdcb
IDENTITY="vPrompt Dev"
OUT=src-tauri/llama
CACHE="${CARGO_TARGET_DIR:-target}/llama-cache"

if [ "$(cat "$OUT/VERSION" 2>/dev/null)" = "$VERSION" ]; then
  echo "llama.cpp $VERSION already in $OUT"
  exit 0
fi

mkdir -p "$CACHE"
rm -rf "$OUT"
mkdir -p "$OUT"
for pair in arm64:arm64 x64:x86_64; do
  rel="${pair%%:*}"; arch="${pair##*:}"
  want_var="SHA_$rel"; want="${!want_var}"
  tgz="$CACHE/llama-$VERSION-bin-macos-$rel.tar.gz"
  if [ ! -f "$tgz" ] || [ "$(shasum -a 256 "$tgz" | cut -d' ' -f1)" != "$want" ]; then
    curl -fsSL -o "$tgz.part" "https://github.com/ggml-org/llama.cpp/releases/download/$VERSION/llama-$VERSION-bin-macos-$rel.tar.gz"
    mv "$tgz.part" "$tgz"
  fi
  got="$(shasum -a 256 "$tgz" | cut -d' ' -f1)"
  if [ "$got" != "$want" ]; then
    echo "sha256 mismatch for $tgz: $got" >&2
    exit 1
  fi
  x="$CACHE/x-$rel"
  rm -rf "$x"; mkdir -p "$x"
  tar -xzf "$tgz" -C "$x"
  src="$x/llama-$VERSION"
  dst="$OUT/$arch"
  mkdir -p "$dst"
  # llama-server and the @rpath libraries it loads (resolved, no symlinks).
  cp -L "$src/llama-server" "$src/libllama-server-impl.dylib" "$src/LICENSE" "$dst/"
  for lib in "$src"/lib*.1.dylib; do
    cp -L "$lib" "$dst/"
  done
  # Drop libraries nothing loads (the CLI tools' impls are not *.1.dylib).
  needed="$( (otool -L "$dst/llama-server"; for f in "$dst"/*.dylib; do otool -L "$f"; done) | awk '/@rpath\//{sub("@rpath/","",$1); print $1}' | sort -u)"
  for f in "$dst"/*.dylib; do
    grep -qx "$(basename "$f")" <<<"$needed" || rm "$f"
  done
  for f in "$dst"/llama-server "$dst"/*.dylib; do
    codesign --force --sign "$IDENTITY" --timestamp=none "$f" >/dev/null 2>&1
  done
  echo "$arch: $(ls "$dst" | tr '\n' ' ')"
done
echo "$VERSION" > "$OUT/VERSION"
