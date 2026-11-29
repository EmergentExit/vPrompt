# Local mode on any machine — design

Date: 2026-11-29. The user asked that local mode be set up "at download time" for
teammates; they left the how to me ("你看吧").

## Problem

Local mode only works on the developer's PC:

- `ModelUrls::default()` points at `E:\项目\工具\models\...` (download = copy from there).
- Windows `server_dir` defaults to `E:\项目\工具\bin\llama-b12129`; the installer ships no llama-server.
- macOS asks the user to `brew install llama.cpp`.
- Settings saved by v0.1.0 store those E: paths, so changing the defaults alone does not reach existing installs.

## Decisions

1. **No models in the installer.** One tier needs 3–7.4 GB (R2T2 1.75 GB + cleanup LLM 1.3–5 GB
   + CUDA llama-server 0.68 GB); GitHub release assets are capped at 2 GiB and NSIS at ~2 GB,
   and tiers differ per machine. The installer stays small; the existing first-run
   license + download flow fetches exactly what this machine's tier needs.
2. **Official sources, nothing re-hosted by us.**
   - R2T2: `netease-youdao/Confucius4-R2T2-GGUF` (official GGUF). Verified 2026-11-29 on the
     12 test clips against our own conversion: 10/12 identical, 2 differ by one character or one
     punctuation mark; loads faster (7.1 s vs 11.7 s), 0.44 s vs 0.49 s per clip.
   - Cleanup LLMs: `unsloth/gemma-4-E4B-it-GGUF`, `unsloth/gemma-4-E2B-it-GGUF`,
     `unsloth/Qwen3.5-2B-GGUF` (byte-identical in size to the dev files).
   - llama-server: llama.cpp release `b12129` (the version validated in dev).
3. **Every file is pinned by sha256** (from the Hugging Face LFS oid / GitHub asset digest);
   a mismatch fails the download.
4. **Mirror fallback**: a `https://huggingface.co/...` download that fails is retried once on
   `https://hf-mirror.com/...` (same path; resumes the `.part` file). For teammates in China.
5. **llama-server is downloaded too** ("runtime"), per flavor:

   | Machine | Archives (b12129) | Download |
   |---|---|---|
   | Windows, tier Gpu / GpuSmall (NVIDIA) | `llama-b12129-bin-win-cuda-12.4-x64.zip` + `cudart-llama-bin-win-cuda-12.4-x64.zip` | 0.68 GB |
   | Windows, tier Cpu | `llama-b12129-bin-win-cpu-x64.zip` | 25 MB |
   | macOS arm64 (Metal) | `llama-b12129-bin-macos-arm64.tar.gz` (top folder `llama-b12129/`, has symlinks) | 17 MB |
   | macOS x64 | `llama-b12129-bin-macos-x64.tar.gz` (same layout) | 12 MB |

   CUDA 12.4 rather than 13.4: works with older NVIDIA drivers. Extracted to
   `<local data>/vPrompt/llama-server/b12129-<flavor>/` via a `.part` folder renamed at the end.
6. **Which llama-server is used** (first hit wins):
   1. the folder set in Settings (not the old dev default);
   2. Windows: the dev folder `E:\项目\工具\bin\llama-b12129` when it exists (developer PC);
   3. macOS: Homebrew / `~/.local/bin` / PATH (existing behaviour);
   4. the managed folder for this machine's flavor — downloadable when missing.
   Only case 1 with a missing file still shows "llama-server not found".
7. **Stale dev paths are repaired on load**: a `model_urls` field equal to an old dev default
   whose file does not exist on this machine becomes the new default. The developer PC keeps
   its E: paths (the files exist).
8. **License**: unchanged — required before any R2T2 file. A runtime-only download needs no license.

## UI

- The missing count includes the runtime; its progress row is labelled 运行组件 / Runtime.
- The Homebrew hint is no longer shown (case 4 replaces it).
- Free-space requirement becomes 8 GiB (largest tier + CUDA runtime + `.part`).

## Out of scope

- AMD/Intel GPU acceleration on Windows (Vulkan build); such machines use the CPU tier as today.
- Publishing a release; release notes are written after both platforms are tested.

## Tests

- Source table: each default URL has a sha256 and size; defaults are https.
- `mirror_of`: huggingface.co → hf-mirror.com; other hosts → None.
- Flavor choice per (os, arch, tier); archive list per flavor.
- Server resolution order (configured / dev / candidates / managed) with temp dirs.
- Download plan includes the runtime only when the managed server is missing; no license needed for it.
- Extraction: zip at root and tar.gz with a top folder + strip, path traversal rejected,
  `.part` folder renamed only on success.
- Stale dev path repair: missing dev path → default URL; existing path kept; custom path kept.
- run_downloads retries on the mirror after a primary failure (local HTTP test server).
