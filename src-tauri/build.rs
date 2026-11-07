use std::path::Path;

/// `bundle.externalBin` (the Claude Code hook sidecar) must exist for
/// tauri-build. `tools/build-hook.mjs` (run by the Tauri before-dev/build
/// commands) puts the real binary there; for plain `cargo build`/`cargo test`
/// an empty placeholder is written, which the app ignores at run time (it then
/// uses cargo's own `vtext-hook.exe`).
fn ensure_hook_sidecar() {
    let triple = std::env::var("TARGET").expect("TARGET");
    let ext = if triple.contains("windows") { ".exe" } else { "" };
    let p = Path::new("binaries").join(format!("vtext-claude-hook-{triple}{ext}"));
    if !p.exists() {
        std::fs::create_dir_all("binaries").expect("create binaries dir");
        std::fs::write(&p, b"").expect("write hook sidecar placeholder");
    }
}

fn main() {
    ensure_hook_sidecar();
    tauri_build::build()
}
