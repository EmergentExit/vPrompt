//! Where the Claude Code hook binary comes from and where it is installed.
//!
//! The app ships the hook as a Tauri sidecar (`vprompt-claude-hook.exe` next to
//! the app exe; built by `tools/build-hook.mjs`). In a plain cargo build the
//! cargo output `vprompt-hook.exe` next to the exe is used instead. Claude Code's
//! settings.json must point at a path that survives app updates and `cargo
//! clean`, so the hook is copied to `%LOCALAPPDATA%\vPrompt\bin\vprompt-hook.exe`
//! and that path is registered.

use std::io;
use std::path::{Path, PathBuf};

/// Sidecar name next to the app exe (bundle `externalBin`, triple suffix stripped).
#[cfg(not(target_os = "macos"))]
pub const SIDECAR_EXE: &str = "vprompt-claude-hook.exe";
#[cfg(target_os = "macos")]
pub const SIDECAR_EXE: &str = "vprompt-claude-hook";
/// Cargo's own output name (dev builds).
#[cfg(not(target_os = "macos"))]
pub const CARGO_EXE: &str = "vprompt-hook.exe";
#[cfg(target_os = "macos")]
pub const CARGO_EXE: &str = "vprompt-hook";
/// Name of the installed copy.
#[cfg(not(target_os = "macos"))]
pub const INSTALLED_EXE: &str = "vprompt-hook.exe";
#[cfg(target_os = "macos")]
pub const INSTALLED_EXE: &str = "vprompt-hook";

/// A real Windows executable (build.rs writes an empty placeholder sidecar
/// when the hook was not built).
#[cfg(not(target_os = "macos"))]
pub fn is_exe(p: &Path) -> bool {
    let Ok(bytes) = std::fs::read(p) else { return false };
    bytes.len() >= 64 && bytes.starts_with(b"MZ")
}

/// A real Mach-O (thin or fat) executable with an exec bit set (build.rs
/// writes an empty placeholder sidecar when the hook was not built).
#[cfg(target_os = "macos")]
pub fn is_exe(p: &Path) -> bool {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let Ok(meta) = f.metadata() else { return false };
    if meta.len() < 64 || meta.permissions().mode() & 0o111 == 0 {
        return false;
    }
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(magic, [0xcf, 0xfa, 0xed, 0xfe] | [0xfe, 0xed, 0xfa, 0xcf] | [0xca, 0xfe, 0xba, 0xbe])
}

/// The hook binary shipped with the app: the sidecar, else the cargo output.
pub fn find_source(exe_dir: &Path) -> Option<PathBuf> {
    [SIDECAR_EXE, CARGO_EXE].iter().map(|n| exe_dir.join(n)).find(|p| is_exe(p))
}

/// Folder the hook is copied to: the chosen folder, else
/// `<local_app_data>\vPrompt\bin`.
pub fn resolve_hook_dir(configured: Option<&str>, local_app_data: Option<&Path>) -> PathBuf {
    match configured.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => local_app_data
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir)
            .join("vPrompt")
            .join("bin"),
    }
}

/// `vprompt-hook.exe` inside `dir`.
pub fn exe_in(dir: &Path) -> PathBuf {
    dir.join(INSTALLED_EXE)
}

/// `<local_app_data>\vPrompt\bin\vprompt-hook.exe`.
#[cfg(all(test, windows))]
pub fn installed_path(local_app_data: &Path) -> PathBuf {
    exe_in(&resolve_hook_dir(None, Some(local_app_data)))
}

fn needs_copy(src: &Path, dest: &Path) -> bool {
    if !is_exe(dest) {
        return true;
    }
    let (Ok(s), Ok(d)) = (std::fs::metadata(src), std::fs::metadata(dest)) else { return true };
    let newer = match (s.modified(), d.modified()) {
        (Ok(a), Ok(b)) => a > b,
        _ => true,
    };
    newer || s.len() != d.len()
}

/// Copies `src` to `dest` when `dest` is missing, not an exe, older or a
/// different size. Writes via a temp file + rename. If `dest` is a valid hook
/// that cannot be replaced right now (Claude Code is running it), it is kept.
/// Returns whether a copy happened.
pub fn stage(src: &Path, dest: &Path) -> io::Result<bool> {
    if !needs_copy(src, dest) {
        return Ok(false);
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = dest.with_extension("exe.tmp");
    std::fs::copy(src, &tmp)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    match std::fs::rename(&tmp, dest) {
        Ok(()) => Ok(true),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if is_exe(dest) { Ok(false) } else { Err(e) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_exe(p: &Path, tag: u8) {
        #[cfg(windows)]
        let mut b = b"MZ".to_vec();
        #[cfg(not(windows))]
        let mut b = vec![0xcf, 0xfa, 0xed, 0xfe];
        b.extend(std::iter::repeat_n(tag, 200));
        std::fs::write(p, b).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn hook_dir_defaults_to_local_app_data_and_honours_a_choice() {
        let lad = Path::new(r"C:\Users\u\AppData\Local");
        assert_eq!(resolve_hook_dir(None, Some(lad)), lad.join("vPrompt").join("bin"));
        assert_eq!(resolve_hook_dir(Some("  "), Some(lad)), lad.join("vPrompt").join("bin"));
        assert_eq!(resolve_hook_dir(Some(r"D:\tools\vprompt"), Some(lad)), Path::new(r"D:\tools\vprompt"));
        assert_eq!(exe_in(Path::new(r"D:\tools\vprompt")), Path::new(r"D:\tools\vprompt").join(INSTALLED_EXE));
    }

    #[test]
    fn find_source_prefers_real_sidecar_and_skips_placeholder() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(find_source(d.path()), None);
        std::fs::write(d.path().join(SIDECAR_EXE), b"").unwrap(); // build.rs placeholder
        assert_eq!(find_source(d.path()), None);
        fake_exe(&d.path().join(CARGO_EXE), 1);
        assert_eq!(find_source(d.path()), Some(d.path().join(CARGO_EXE)));
        fake_exe(&d.path().join(SIDECAR_EXE), 2);
        assert_eq!(find_source(d.path()), Some(d.path().join(SIDECAR_EXE)));
    }

    // Windows-only for now: asserts the `.exe` name and `MZ` checks (Task 4 adds the macOS equivalent).
    #[cfg(windows)]
    #[test]
    fn stage_copies_once_and_replaces_when_newer() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("app").join(SIDECAR_EXE);
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        fake_exe(&src, 1);
        let dest = installed_path(&d.path().join("lad"));
        assert!(dest.ends_with(r"vPrompt\bin\vprompt-hook.exe"));
        assert!(stage(&src, &dest).unwrap());
        assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src).unwrap());
        // Same file again: no copy.
        assert!(!stage(&src, &dest).unwrap());
        // Newer build: replaced.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut b = b"MZ".to_vec();
        b.extend(std::iter::repeat_n(7u8, 300));
        std::fs::write(&src, &b).unwrap();
        assert!(stage(&src, &dest).unwrap());
        assert_eq!(std::fs::read(&dest).unwrap(), b);
        // A corrupt installed copy is repaired.
        std::fs::write(&dest, b"junk").unwrap();
        assert!(stage(&src, &dest).unwrap());
        assert!(is_exe(&dest));
    }

    // Windows-only for now: asserts the backslash `.exe` path in settings.json (Task 4 adds the macOS equivalent).
    #[cfg(windows)]
    #[test]
    fn hooks_point_at_the_installed_copy() {
        // Temp Claude settings only; never the real ~/.claude/settings.json.
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join(CARGO_EXE);
        fake_exe(&src, 3);
        let dest = installed_path(&d.path().join("lad"));
        stage(&src, &dest).unwrap();
        let settings = d.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        vprompt_core::hook_install::install_hooks(&settings, &dest).unwrap();
        assert!(vprompt_core::hook_install::hooks_installed(&settings, &dest));
        assert!(!vprompt_core::hook_install::hooks_installed(&settings, &src));
        let raw = std::fs::read_to_string(&settings).unwrap();
        assert!(raw.contains(r"vPrompt\\bin\\vprompt-hook.exe"), "{raw}");
    }

    #[cfg(target_os = "macos")]
    fn write_mode(p: &Path, magic: &[u8], mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let mut b = magic.to_vec();
        b.extend(std::iter::repeat_n(0u8, 200));
        std::fs::write(p, b).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macho_and_fat_headers_count_as_exe() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h");
        for magic in [[0xcf, 0xfa, 0xed, 0xfe], [0xfe, 0xed, 0xfa, 0xcf], [0xca, 0xfe, 0xba, 0xbe]] {
            write_mode(&p, &magic, 0o755);
            assert!(is_exe(&p), "{magic:x?}");
            write_mode(&p, &magic, 0o644);
            assert!(!is_exe(&p), "no exec bit {magic:x?}");
        }
        write_mode(&p, b"MZ", 0o755);
        assert!(!is_exe(&p));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn installed_hook_path_with_spaces_is_quoted_in_settings() {
        // Temp Claude settings only; never the real ~/.claude/settings.json.
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join(CARGO_EXE);
        fake_exe(&src, 3);
        let dir = resolve_hook_dir(None, Some(&d.path().join("Application Support")));
        assert!(dir.ends_with("Application Support/vPrompt/bin"));
        let dest = exe_in(&dir);
        stage(&src, &dest).unwrap();
        let settings = d.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        vprompt_core::hook_install::install_hooks(&settings, &dest).unwrap();
        assert!(vprompt_core::hook_install::hooks_installed(&settings, &dest));
        let raw = std::fs::read_to_string(&settings).unwrap();
        // JSON-escaped: "\"<path>\" # vprompt"
        let want = format!("\\\"{}\\\" # vprompt", dest.display());
        assert!(raw.contains(&want), "{raw}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn copied_hook_is_executable() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join(SIDECAR_EXE);
        fake_exe(&src, 1);
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o700)).unwrap();
        let dest = d.path().join("Application Support").join("vPrompt").join("bin").join(INSTALLED_EXE);
        assert!(stage(&src, &dest).unwrap());
        assert_eq!(std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(is_exe(&dest));
        assert!(!stage(&src, &dest).unwrap()); // unchanged: no second copy
        // Repair of a corrupt copy keeps it executable.
        std::fs::write(&dest, b"junk").unwrap();
        assert!(stage(&src, &dest).unwrap());
        assert_eq!(std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o755);
    }
}
