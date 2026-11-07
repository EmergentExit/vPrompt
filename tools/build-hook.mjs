// Builds the Claude Code hook (crates/vtext-hook) and places it where Tauri
// expects the `bundle.externalBin` sidecar: src-tauri/binaries/vtext-claude-hook-<triple>.exe.
// Run by tauri.conf.json beforeDevCommand / beforeBuildCommand.
// Profile: release when TAURI_ENV_DEBUG is "false" (tauri build) or --release; else debug.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const release = process.argv.includes("--release") || process.env.TAURI_ENV_DEBUG === "false";

const triple =
  process.env.TAURI_ENV_TARGET_TRIPLE ||
  /^host: (\S+)$/m.exec(execFileSync("rustc", ["-vV"], { encoding: "utf8" }))[1];
const ext = triple.includes("windows") ? ".exe" : "";

const args = ["build", "-p", "vtext-hook"];
if (release) args.push("--release");
if (process.env.TAURI_ENV_TARGET_TRIPLE) args.push("--target", triple);
execFileSync("cargo", args, { cwd: root, stdio: "inherit" });

const targetDir = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, "target");
const profileDir = join(targetDir, ...(process.env.TAURI_ENV_TARGET_TRIPLE ? [triple] : []), release ? "release" : "debug");
const src = join(profileDir, `vtext-hook${ext}`);
const destDir = join(root, "src-tauri", "binaries");
mkdirSync(destDir, { recursive: true });
const dest = join(destDir, `vtext-claude-hook-${triple}${ext}`);
copyFileSync(src, dest);
console.log(`vtext-hook -> ${dest}`);
