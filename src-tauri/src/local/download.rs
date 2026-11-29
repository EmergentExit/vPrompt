//! Model download: HTTP with Range resume, or copy for `file://` URLs and plain paths.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

async fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut f = tokio::fs::File::open(p).await?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Downloads `url` to `dest` via `dest.part`, then renames. `progress(done, total)`;
/// total is 0 when unknown. Verifies `sha256` (hex) when given.
pub async fn download(
    url: &str,
    dest: &Path,
    sha256: Option<&str>,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
    }
    let part = part_path(dest);
    if url.starts_with("http://") || url.starts_with("https://") {
        fetch_http(url, &part, &progress).await?;
    } else {
        let src = url
            .strip_prefix("file:///")
            .or_else(|| url.strip_prefix("file://"))
            .unwrap_or(url);
        copy_local(Path::new(src), &part, &progress).await?;
    }
    if let Some(want) = sha256 {
        let got = sha256_file(&part).await.map_err(|e| e.to_string())?;
        if !got.eq_ignore_ascii_case(want) {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(format!("sha256 mismatch: expected {want}, got {got}"));
        }
    }
    tokio::fs::rename(&part, dest).await.map_err(|e| e.to_string())
}

async fn copy_local(src: &Path, part: &Path, progress: &impl Fn(u64, u64)) -> Result<(), String> {
    let mut inp = tokio::fs::File::open(src)
        .await
        .map_err(|e| format!("{}: {e}", src.display()))?;
    let total = inp.metadata().await.map_err(|e| e.to_string())?.len();
    let mut out = tokio::fs::File::create(part).await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = inp.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, total);
    }
    out.flush().await.map_err(|e| e.to_string())?;
    if total == 0 {
        progress(0, 0);
    }
    Ok(())
}

async fn fetch_http(url: &str, part: &Path, progress: &impl Fn(u64, u64)) -> Result<(), String> {
    // No overall timeout (files are gigabytes); a blocked host or a stalled
    // connection fails instead of hanging (then the mirror is tried).
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let mut have = tokio::fs::metadata(part).await.map(|m| m.len()).unwrap_or(0);
    let mut retried = false;
    let mut resp = loop {
        let mut req = client.get(url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if resp.status().as_u16() == 416 && !retried {
            // Stale or oversized partial file: restart from scratch.
            let _ = tokio::fs::remove_file(part).await;
            have = 0;
            retried = true;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("download failed: HTTP {}", resp.status()));
        }
        break resp;
    };
    let resumed = resp.status().as_u16() == 206;
    let base = if resumed { have } else { 0 };
    let total = resp.content_length().map(|l| l + base).unwrap_or(0);
    let mut out = if resumed {
        tokio::fs::OpenOptions::new().append(true).open(part).await
    } else {
        tokio::fs::File::create(part).await
    }
    .map_err(|e| e.to_string())?;
    let mut done = base;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        done += chunk.len() as u64;
        progress(done, total);
    }
    out.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn download_copies_local_path_and_reports_progress() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        std::fs::write(&src, vec![7u8; 5000]).unwrap();
        let dest = d.path().join("out/dest.bin");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        download(src.to_str().unwrap(), &dest, None, move |a, b| s2.lock().unwrap().push((a, b)))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap().len(), 5000);

        assert_eq!(seen.lock().unwrap().last().copied(), Some((5000, 5000)));
    }

    #[tokio::test]
    async fn download_resumes_partial() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        std::fs::write(d.path().join("m.gguf.part"), b"hello ").unwrap();
        let mut srv = mockito::Server::new_async().await;
        let m = srv
            .mock("GET", "/m.gguf")
            .match_header("range", "bytes=6-")
            .with_status(206)
            .with_header("content-range", "bytes 6-10/11")
            .with_body("world")
            .create_async()
            .await;
        let url = format!("{}/m.gguf", srv.url());
        let sha = sha256_hex(b"hello world");
        download(&url, &dest, Some(&sha), |_, _| {}).await.unwrap();
        m.assert_async().await;
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");
    }

    #[tokio::test]
    async fn download_rejects_bad_sha() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("s");
        std::fs::write(&src, b"abc").unwrap();
        let dest = d.path().join("d");
        let r = download(src.to_str().unwrap(), &dest, Some("00"), |_, _| {}).await;
        assert!(r.is_err());
        assert!(!dest.exists());
    }
}
