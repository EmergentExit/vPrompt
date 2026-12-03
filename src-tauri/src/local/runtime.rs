//! The llama-server runtime downloaded from the llama.cpp release (`b12129`, the
//! version validated in dev), per machine flavor. Archives are pinned by sha256
//! (GitHub asset digests, read 2026-11-29) and unpacked into
//! `<local data>/vPrompt/llama-server/b12129-<flavor>/` via a `.part` folder.
use std::path::{Component, Path, PathBuf};

use super::download::{download_first, sha256_file};
use super::hardware::Tier;

pub const LLAMA_BUILD: &str = "b12129";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// Windows x64 with an NVIDIA GPU (tiers Gpu / GpuSmall): CUDA 12.4 build.
    WinCuda,
    /// Windows x64 without a usable GPU (tier Cpu).
    WinCpu,
    /// macOS on Apple silicon (Metal).
    MacArm64,
    /// macOS on Intel.
    MacX64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    TarGz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    /// Leading folder inside the archive to drop ("" = files at the root).
    pub strip: String,
    pub kind: Kind,
}

/// The flavor for an OS / CPU architecture (`std::env::consts` names) and tier;
/// None where no build is offered.
pub fn flavor_for(os: &str, arch: &str, tier: Tier) -> Option<Flavor> {
    match (os, arch) {
        ("windows", "x86_64") if tier == Tier::Cpu => Some(Flavor::WinCpu),
        ("windows", "x86_64") => Some(Flavor::WinCuda),
        ("macos", "aarch64") => Some(Flavor::MacArm64),
        ("macos", "x86_64") => Some(Flavor::MacX64),
        _ => None,
    }
}

/// This machine's flavor for `tier`.
pub fn this_flavor(tier: Tier) -> Option<Flavor> {
    flavor_for(std::env::consts::OS, std::env::consts::ARCH, tier)
}

const RELEASE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12129/";

fn asset(name: &str, sha256: &str, size: u64, kind: Kind) -> Archive {
    Archive {
        url: format!("{RELEASE}{name}"),
        sha256: sha256.into(),
        size,
        // The macOS archives hold everything under `llama-b12129/`.
        strip: if kind == Kind::TarGz { format!("llama-{LLAMA_BUILD}") } else { String::new() },
        kind,
    }
}

impl Flavor {
    pub fn slug(self) -> &'static str {
        match self {
            Flavor::WinCuda => "win-cuda",
            Flavor::WinCpu => "win-cpu",
            Flavor::MacArm64 => "macos-arm64",
            Flavor::MacX64 => "macos-x64",
        }
    }

    pub fn archives(self) -> Vec<Archive> {
        match self {
            Flavor::WinCuda => vec![
                asset(
                    "llama-b12129-bin-win-cuda-12.4-x64.zip",
                    "c3e157e6262f077771c13081180fd5b9e258603ceaae2477fc15a67918614cac",
                    288_917_782,
                    Kind::Zip,
                ),
                asset(
                    "cudart-llama-bin-win-cuda-12.4-x64.zip",
                    "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
                    391_443_627,
                    Kind::Zip,
                ),
            ],
            Flavor::WinCpu => vec![asset(
                "llama-b12129-bin-win-cpu-x64.zip",
                "dc0a41cba90e986652d18c41675c01d316d2df1232138421172be129cac416b5",
                24_730_515,
                Kind::Zip,
            )],
            Flavor::MacArm64 => vec![asset(
                "llama-b12129-bin-macos-arm64.tar.gz",
                "509f725c1364bea48b843f366d327dc9ee21ea125befeec1860436151b01a78f",
                16_671_904,
                Kind::TarGz,
            )],
            Flavor::MacX64 => vec![asset(
                "llama-b12129-bin-macos-x64.tar.gz",
                "42dfe1adfcc7168933b9505ddcd2e9abc5cf41adc404477879430720fa40862e",
                12_411_630,
                Kind::TarGz,
            )],
        }
    }

    /// Total download size of the archives (bytes).
    pub fn download_size(self) -> u64 {
        self.archives().iter().map(|a| a.size).sum()
    }
}

/// `<base>/vPrompt/llama-server/b12129-<slug>`.
pub fn managed_dir(local_data_base: &Path, f: Flavor) -> PathBuf {
    local_data_base.join("vPrompt").join("llama-server").join(format!("{LLAMA_BUILD}-{}", f.slug()))
}

/// The path of an entry below the unpack folder: plain components only, with
/// the leading `strip` folder removed. Ok(None) for the `strip` folder itself.
fn safe_rel(name: &Path, strip: &str) -> Result<Option<PathBuf>, String> {
    let mut parts = Vec::new();
    for c in name.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_owned()),
            Component::CurDir => {}
            _ => return Err(format!("unsafe archive entry: {}", name.display())),
        }
    }
    if !strip.is_empty() {
        if parts.first().is_none_or(|p| p != strip) {
            return Err(format!("archive entry outside {strip}/: {}", name.display()));
        }
        parts.remove(0);
    }
    Ok((!parts.is_empty()).then(|| parts.iter().collect()))
}

/// Unpacks `archive` into `into`, dropping the leading `strip` folder. Entries
/// that would land outside `into` are refused.
pub fn unpack(archive: &Path, kind: Kind, strip: &str, into: &Path) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", archive.display());
    std::fs::create_dir_all(into).map_err(|e| err(&e))?;
    let file = std::fs::File::open(archive).map_err(|e| err(&e))?;
    match kind {
        Kind::Zip => {
            let mut z = zip::ZipArchive::new(file).map_err(|e| err(&e))?;
            for i in 0..z.len() {
                let mut e = z.by_index(i).map_err(|e| err(&e))?;
                let Some(rel) = safe_rel(Path::new(e.name()), strip)? else { continue };
                let dest = into.join(rel);
                if e.is_dir() {
                    std::fs::create_dir_all(&dest).map_err(|e| err(&e))?;
                    continue;
                }
                if let Some(p) = dest.parent() {
                    std::fs::create_dir_all(p).map_err(|e| err(&e))?;
                }
                let mut out = std::fs::File::create(&dest).map_err(|e| err(&e))?;
                std::io::copy(&mut e, &mut out).map_err(|e| err(&e))?;
                #[cfg(unix)]
                if let Some(mode) = e.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode & 0o777));
                }
            }
        }
        Kind::TarGz => {
            let mut t = tar::Archive::new(flate2::read::GzDecoder::new(file));
            for entry in t.entries().map_err(|e| err(&e))? {
                let mut e = entry.map_err(|e| err(&e))?;
                let name = e.path().map_err(|e| err(&e))?.into_owned();
                let Some(rel) = safe_rel(&name, strip)? else { continue };
                // Symlinks (dylib aliases) must point inside the folder too.
                if let Some(target) = e.link_name().map_err(|e| err(&e))? {
                    if target.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
                        return Err(format!("unsafe link in archive: {}", name.display()));
                    }
                }
                let dest = into.join(rel);
                if let Some(p) = dest.parent() {
                    std::fs::create_dir_all(p).map_err(|e| err(&e))?;
                }
                e.unpack(&dest).map_err(|e| err(&e))?;
            }
        }
    }
    Ok(())
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let mut s = dir.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Downloads and unpacks `archives` into `dir`. Nothing is left at `dir` unless
/// every archive downloaded, verified and unpacked. After a failure the
/// downloads stay in `<dir>.dl` (finished archives and `.part` files), so the
/// next try skips or resumes them. `progress(done, total)` runs over all
/// archives together.
pub async fn install(archives: &[Archive], dir: &Path, progress: impl Fn(u64, u64)) -> Result<(), String> {
    let part = sibling(dir, ".part");
    let dl = sibling(dir, ".dl");
    let r = install_inner(archives, dir, &part, &dl, &progress).await;
    if r.is_ok() {
        let _ = std::fs::remove_dir_all(&dl);
    } else {
        let _ = std::fs::remove_dir_all(&part);
    }
    r
}

async fn install_inner(
    archives: &[Archive],
    dir: &Path,
    part: &Path,
    dl: &Path,
    progress: &impl Fn(u64, u64),
) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(part);
    let total: u64 = archives.iter().map(|a| a.size).sum();
    let mut base = 0u64;
    let mut files = Vec::new();
    for a in archives {
        let name = a.url.rsplit('/').next().unwrap_or("archive");
        let file = dl.join(name);
        // Finished by an earlier, failed install: keep it.
        let have = matches!(sha256_file(&file).await, Ok(h) if h.eq_ignore_ascii_case(&a.sha256));
        if !have {
            download_first(std::slice::from_ref(&a.url), &file, Some(&a.sha256), |d, _| progress(base + d, total)).await?;
        }
        base += a.size;
        progress(base, total);
        files.push((file, a.kind, a.strip.clone()));
    }
    let (part2, dir2) = (part.to_path_buf(), dir.to_path_buf());
    tokio::task::spawn_blocking(move || {
        for (file, kind, strip) in &files {
            unpack(file, *kind, strip, &part2)?;
        }
        if dir2.exists() {
            std::fs::remove_dir_all(&dir2).map_err(|e| format!("{}: {e}", dir2.display()))?;
        }
        std::fs::rename(&part2, &dir2).map_err(|e| format!("{}: {e}", dir2.display()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for (name, body) in files {
                z.start_file(*name, o).unwrap();
                z.write_all(body).unwrap();
            }
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    fn tgz_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut t = tar::Builder::new(enc);
        for (name, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o755);
            // Bypasses the builder's own path checks so a hostile name can be tested.
            let name_bytes = name.as_bytes();
            h.as_old_mut().name[..name_bytes.len()].copy_from_slice(name_bytes);
            h.set_cksum();
            t.append(&h, *body).unwrap();
        }
        t.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn flavor_follows_os_arch_and_tier() {
        assert_eq!(flavor_for("windows", "x86_64", Tier::Gpu), Some(Flavor::WinCuda));
        assert_eq!(flavor_for("windows", "x86_64", Tier::GpuSmall), Some(Flavor::WinCuda));
        assert_eq!(flavor_for("windows", "x86_64", Tier::Cpu), Some(Flavor::WinCpu));
        assert_eq!(flavor_for("macos", "aarch64", Tier::Gpu), Some(Flavor::MacArm64));
        assert_eq!(flavor_for("macos", "aarch64", Tier::Cpu), Some(Flavor::MacArm64));
        assert_eq!(flavor_for("macos", "x86_64", Tier::Cpu), Some(Flavor::MacX64));
        assert_eq!(flavor_for("windows", "aarch64", Tier::Cpu), None);
        assert_eq!(flavor_for("linux", "x86_64", Tier::Cpu), None);
    }

    #[test]
    fn archives_are_pinned_release_assets() {
        for f in [Flavor::WinCuda, Flavor::WinCpu, Flavor::MacArm64, Flavor::MacX64] {
            let a = f.archives();
            assert!(!a.is_empty());
            for x in &a {
                assert!(x.url.starts_with("https://github.com/ggml-org/llama.cpp/releases/download/b12129/"), "{}", x.url);
                assert_eq!(x.sha256.len(), 64);
                assert!(x.size > 1_000_000);
            }
        }
        let cuda = Flavor::WinCuda.archives();
        assert_eq!(cuda.len(), 2);
        assert!(cuda.iter().any(|a| a.url.ends_with("cudart-llama-bin-win-cuda-12.4-x64.zip")));
        assert!(cuda.iter().all(|a| a.kind == Kind::Zip && a.strip.is_empty()));
        let mac = Flavor::MacArm64.archives();
        assert_eq!((mac[0].kind, mac[0].strip.as_str()), (Kind::TarGz, "llama-b12129"));
        assert_eq!(Flavor::WinCuda.download_size(), 288_917_782 + 391_443_627);
    }

    #[test]
    fn managed_dir_is_per_build_and_flavor() {
        let d = managed_dir(Path::new("/base"), Flavor::WinCpu);
        assert_eq!(d, Path::new("/base").join("vPrompt").join("llama-server").join("b12129-win-cpu"));
        assert_ne!(managed_dir(Path::new("/b"), Flavor::WinCuda), managed_dir(Path::new("/b"), Flavor::WinCpu));
    }

    #[test]
    fn zip_files_at_the_root_are_unpacked() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.zip");
        std::fs::write(&a, zip_with(&[("llama-server.exe", b"exe"), ("sub/ggml.dll", b"dll")])).unwrap();
        let into = d.path().join("out");
        unpack(&a, Kind::Zip, "", &into).unwrap();
        assert_eq!(std::fs::read(into.join("llama-server.exe")).unwrap(), b"exe");
        assert_eq!(std::fs::read(into.join("sub").join("ggml.dll")).unwrap(), b"dll");
    }

    #[test]
    fn tar_gz_top_folder_is_stripped() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.tgz");
        std::fs::write(&a, tgz_with(&[("llama-b12129/llama-server", b"bin"), ("llama-b12129/libggml.dylib", b"lib")])).unwrap();
        let into = d.path().join("out");
        unpack(&a, Kind::TarGz, "llama-b12129", &into).unwrap();
        assert_eq!(std::fs::read(into.join("llama-server")).unwrap(), b"bin");
        assert_eq!(std::fs::read(into.join("libggml.dylib")).unwrap(), b"lib");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(into.join("llama-server")).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "the server must stay executable");
        }
    }

    #[test]
    fn entries_escaping_the_folder_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let z = d.path().join("evil.zip");
        std::fs::write(&z, zip_with(&[("../evil.txt", b"x")])).unwrap();
        assert!(unpack(&z, Kind::Zip, "", &d.path().join("o1")).is_err());
        let t = d.path().join("evil.tgz");
        std::fs::write(&t, tgz_with(&[("llama-b12129/../../evil.txt", b"x")])).unwrap();
        assert!(unpack(&t, Kind::TarGz, "llama-b12129", &d.path().join("o2")).is_err());
        assert!(!d.path().join("evil.txt").exists());
        assert!(!d.path().parent().unwrap().join("evil.txt").exists());
    }

    fn archive_at(url: String, body: &[u8]) -> Archive {
        Archive {
            url,
            sha256: super::super::download::sha256_hex(body),
            size: body.len() as u64,
            strip: String::new(),
            kind: Kind::Zip,
        }
    }

    #[tokio::test]
    async fn install_downloads_every_archive_into_one_folder() {
        let d = tempfile::tempdir().unwrap();
        let one = zip_with(&[("llama-server.exe", b"exe")]);
        let two = zip_with(&[("cudart64_12.dll", b"rt")]);
        let mut srv = mockito::Server::new_async().await;
        let _a = srv.mock("GET", "/one.zip").with_body(one.clone()).create_async().await;
        let _b = srv.mock("GET", "/two.zip").with_body(two.clone()).create_async().await;
        let archives = [archive_at(format!("{}/one.zip", srv.url()), &one), archive_at(format!("{}/two.zip", srv.url()), &two)];
        let dir = d.path().join("b12129-win-cuda");
        let last = std::sync::Mutex::new((0, 0));
        install(&archives, &dir, |a, b| *last.lock().unwrap() = (a, b)).await.unwrap();
        assert!(dir.join("llama-server.exe").is_file());
        assert!(dir.join("cudart64_12.dll").is_file());
        let total = (one.len() + two.len()) as u64;
        assert_eq!(*last.lock().unwrap(), (total, total));
        // Only the finished folder is left.
        let names: Vec<_> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("b12129-win-cuda")]);
    }

    #[tokio::test]
    async fn a_failed_install_keeps_finished_archives_for_the_next_try() {
        let d = tempfile::tempdir().unwrap();
        let one = zip_with(&[("llama-server.exe", b"exe")]);
        let two = zip_with(&[("cudart64_12.dll", b"rt")]);
        let mut srv = mockito::Server::new_async().await;
        let a = srv.mock("GET", "/one.zip").with_body(one.clone()).expect(1).create_async().await;
        let bad = srv.mock("GET", "/two.zip").with_body("not what was pinned").create_async().await;
        let archives = [archive_at(format!("{}/one.zip", srv.url()), &one), archive_at(format!("{}/two.zip", srv.url()), &two)];
        let dir = d.path().join("rt");
        assert!(install(&archives, &dir, |_, _| {}).await.is_err());
        assert!(!dir.exists());
        assert!(!sibling(&dir, ".part").exists(), "no half-unpacked folder");

        bad.remove_async().await;
        let _good = srv.mock("GET", "/two.zip").with_body(two.clone()).create_async().await;
        install(&archives, &dir, |_, _| {}).await.unwrap();
        a.assert_async().await; // one.zip came from the first try
        assert!(dir.join("llama-server.exe").is_file() && dir.join("cudart64_12.dll").is_file());
        let names: Vec<_> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("rt")], "downloads are removed once installed");
    }

    /// Live: downloads the real runtime of `VPROMPT_RUNTIME_FLAVOR` (win-cuda,
    /// win-cpu, macos-arm64, macos-x64) into `VPROMPT_RUNTIME_DIR` and runs
    /// `llama-server --version`.
    #[tokio::test]
    #[ignore]
    async fn live_install_from_env() {
        let slug = std::env::var("VPROMPT_RUNTIME_FLAVOR").expect("VPROMPT_RUNTIME_FLAVOR");
        let root = PathBuf::from(std::env::var("VPROMPT_RUNTIME_DIR").expect("VPROMPT_RUNTIME_DIR"));
        let f = [Flavor::WinCuda, Flavor::WinCpu, Flavor::MacArm64, Flavor::MacX64]
            .into_iter()
            .find(|f| f.slug() == slug)
            .expect("unknown flavor");
        let dir = root.join(format!("{LLAMA_BUILD}-{slug}"));
        install(&f.archives(), &dir, |_, _| {}).await.unwrap();
        let exe = dir.join(if cfg!(windows) { "llama-server.exe" } else { "llama-server" });
        let out = std::process::Command::new(&exe).arg("--version").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        println!("{}: {text}", exe.display());
        assert!(text.contains("12129"), "{text}");
    }
}
