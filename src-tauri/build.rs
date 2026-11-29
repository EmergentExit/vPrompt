use std::path::Path;

/// `bundle.externalBin` (the Claude Code hook sidecar) must exist for
/// tauri-build. `tools/build-hook.mjs` (run by the Tauri before-dev/build
/// commands) puts the real binary there; for plain `cargo build`/`cargo test`
/// an empty placeholder is written, which the app ignores at run time (it then
/// uses cargo's own `vprompt-hook.exe`).
fn ensure_hook_sidecar() {
    let triple = std::env::var("TARGET").expect("TARGET");
    let ext = if triple.contains("windows") { ".exe" } else { "" };
    let p = Path::new("binaries").join(format!("vprompt-claude-hook-{triple}{ext}"));
    if !p.exists() {
        std::fs::create_dir_all("binaries").expect("create binaries dir");
        std::fs::write(&p, b"").expect("write hook sidecar placeholder");
    }
}

fn main() {
    ensure_hook_sidecar();
    // Every binary (app and test harnesses) needs the Common-Controls v6
    // activation dependency: muda/rfd import TaskDialogIndirect at load time.
    // tauri-build's resource manifest only reaches bins and would duplicate the
    // resource on test binaries, so link one manifest into all targets instead.
    #[cfg(windows)]
    {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("app.manifest");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }
    #[cfg(windows)]
    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new_without_app_manifest().window_icon_path("icons/icon.ico"),
    );
    #[cfg(not(windows))]
    let attributes = tauri_build::Attributes::default();
    if let Err(e) = tauri_build::try_build(attributes) {
        panic!("tauri-build failed: {e:#}");
    }
}
