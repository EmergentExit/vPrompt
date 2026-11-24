// Builds the Claude Code hook (crates/vprompt-hook) and places it where Tauri
// expects the `bundle.externalBin` sidecar: src-tauri/binaries/vprompt-claude-hook-<triple>.exe.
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

const targetDir = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(root, "target");
const destDir = join(root, "src-tauri", "binaries");
mkdirSync(destDir, { recursive: true });

function build(buildTriple, explicitTarget) {
  const args = ["build", "-p", "vprompt-hook"];
  if (release) args.push("--release");
  if (explicitTarget) args.push("--target", buildTriple);
  execFileSync("cargo", args, { cwd: root, stdio: "inherit" });
  const profileDir = join(targetDir, ...(explicitTarget ? [buildTriple] : []), release ? "release" : "debug");
  return join(profileDir, `vprompt-hook${buildTriple.includes("windows") ? ".exe" : ""}`);
}

const dest = join(destDir, `vprompt-claude-hook-${triple}${ext}`);
if (triple === "universal-apple-darwin") {
  // Tauri's universal macOS bundle: build both slices and merge them.
  const slices = ["x86_64-apple-darwin", "aarch64-apple-darwin"].map((t) => build(t, true));
  execFileSync("lipo", ["-create", "-output", dest, ...slices], { stdio: "inherit" });
} else {
  copyFileSync(build(triple, Boolean(process.env.TAURI_ENV_TARGET_TRIPLE)), dest);
}
console.log(`vprompt-hook -> ${dest}`);
