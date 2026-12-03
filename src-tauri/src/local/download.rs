//! Model download: HTTP with Range resume, or copy for `file://` URLs and plain paths.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufWriter};

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Feeds the file at `p` into `h`.
async fn hash_into(p: &Path, h: &mut Sha256) -> std::io::Result<()> {
    let mut f = tokio::fs::File::open(p).await?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        h.update(&buf[..n]);
    }
}

pub(crate) async fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    hash_into(p, &mut h).await?;
    Ok(hex::encode(h.finalize()))
}

/// How long one source is tried before the next one takes over.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Extra tries on the same source after a transfer broke off mid-file.
    pub retries: u32,
    /// Wait before the first retry; doubles with each one.
    pub backoff: Duration,
    /// A source that is not the last one is dropped when it delivers less
    /// than `min_rate` bytes/s over `rate_window`.
    pub min_rate: u64,
    pub rate_window: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            retries: 4,
            backoff: Duration::from_secs(2),
            min_rate: 150 * 1024,
            rate_window: Duration::from_secs(15),
        }
    }
}

/// Why an attempt ended without a finished file.
enum Failure {
    /// Data arrived, then the transfer broke off: the same source is worth another try.
    Broken(String),
    /// Nothing more to get from this source (unreachable, HTTP error, too slow, bad file).
    Next(String),
}

impl Failure {
    fn text(self) -> String {
        match self {
            Failure::Broken(e) | Failure::Next(e) => e,
        }
    }
}

/// Downloads `url` to `dest` via `dest.part`, then renames. `progress(done, total)`;
/// total is 0 when unknown. Verifies `sha256` (hex) when given.
pub async fn download(
    url: &str,
    dest: &Path,
    sha256: Option<&str>,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    attempt(url, dest, sha256, &progress, None).await.map_err(Failure::text)
}

/// One try at `url`. `slow`: (min bytes/s, window) below which the source is given up.
async fn attempt(
    url: &str,
    dest: &Path,
    sha256: Option<&str>,
    progress: &impl Fn(u64, u64),
    slow: Option<(u64, Duration)>,
) -> Result<(), Failure> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| Failure::Next(e.to_string()))?;
    }
    let part = part_path(dest);
    let got = if url.starts_with("http://") || url.starts_with("https://") {
        fetch_http(url, &part, progress, slow).await?
    } else {
        let src = url
            .strip_prefix("file:///")
            .or_else(|| url.strip_prefix("file://"))
            .unwrap_or(url);
        copy_local(Path::new(src), &part, progress).await.map_err(Failure::Next)?
    };
    if let Some(want) = sha256 {
        if !got.eq_ignore_ascii_case(want) {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(Failure::Next(format!("sha256 mismatch: expected {want}, got {got}")));
        }
    }
    tokio::fs::rename(&part, dest).await.map_err(|e| Failure::Next(e.to_string()))
}

/// The hf-mirror.com copy of a huggingface.co URL (same path), for networks
/// where huggingface.co is slow or blocked.
pub fn mirror_of(url: &str) -> Option<String> {
    url.strip_prefix("https://huggingface.co/").map(|rest| format!("https://hf-mirror.com/{rest}"))
}

/// Tries each source in order until one downloads (and verifies); a partial
/// `.part` file is resumed by the next source. Err joins every source's error.
pub async fn download_first(
    urls: &[String],
    dest: &Path,
    sha256: Option<&str>,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    download_first_with(urls, dest, sha256, progress, Policy::default()).await
}

/// `download_first` with an explicit `Policy`: a transfer that breaks off after
/// data arrived is resumed from the same source (up to `retries` times, with
/// backoff); an unreachable, failing or slow source hands over to the next.
/// The last source is never dropped for being slow.
pub async fn download_first_with(
    urls: &[String],
    dest: &Path,
    sha256: Option<&str>,
    progress: impl Fn(u64, u64),
    policy: Policy,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for (i, url) in urls.iter().enumerate() {
        let slow = (i + 1 < urls.len()).then_some((policy.min_rate, policy.rate_window));
        let (mut retries, mut wait) = (policy.retries, policy.backoff);
        loop {
            match attempt(url, dest, sha256, &progress, slow).await {
                Ok(()) => return Ok(()),
                Err(Failure::Broken(_)) if retries > 0 => {
                    retries -= 1;
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                }
                Err(f) => {
                    errors.push(format!("{url}: {}", f.text()));
                    break;
                }
            }
        }
    }
    Err(errors.join("; "))
}

/// Copies `src` to `part`; returns the copy's sha256.
async fn copy_local(src: &Path, part: &Path, progress: &impl Fn(u64, u64)) -> Result<String, String> {
    let mut inp = tokio::fs::File::open(src)
        .await
        .map_err(|e| format!("{}: {e}", src.display()))?;
    let total = inp.metadata().await.map_err(|e| e.to_string())?.len();
    let file = tokio::fs::File::create(part).await.map_err(|e| e.to_string())?;
    let mut out = BufWriter::with_capacity(WRITE_BUF, file);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = inp.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
        h.update(&buf[..n]);
        done += n as u64;
        progress(done, total);
    }
    out.flush().await.map_err(|e| e.to_string())?;
    if total == 0 {
        progress(0, 0);
    }
    Ok(hex::encode(h.finalize()))
}

/// Network chunks are a few KiB; writing them one by one costs a blocking-pool
/// round trip each.
const WRITE_BUF: usize = 2 << 20;

/// Fetches `url` into `part`, resuming what is there; returns the whole file's sha256.
async fn fetch_http(
    url: &str,
    part: &Path,
    progress: &impl Fn(u64, u64),
    slow: Option<(u64, Duration)>,
) -> Result<String, Failure> {
    // No overall timeout (files are GBs); a stalled connection must still fail.
    let client = vprompt_core::client::client_builder(url)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| Failure::Next(e.to_string()))?;
    let mut have = tokio::fs::metadata(part).await.map(|m| m.len()).unwrap_or(0);
    let mut retried = false;
    let mut resp = loop {
        let mut req = client.get(url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await.map_err(|e| Failure::Next(e.to_string()))?;
        if resp.status().as_u16() == 416 && !retried {
            // Stale or oversized partial file: restart from scratch.
            let _ = tokio::fs::remove_file(part).await;
            have = 0;
            retried = true;
            continue;
        }
        if !resp.status().is_success() {
            return Err(Failure::Next(format!("download failed: HTTP {}", resp.status())));
        }
        break resp;
    };
    let resumed = resp.status().as_u16() == 206;
    let mut h = Sha256::new();
    let base = if resumed {
        hash_into(part, &mut h).await.map_err(|e| Failure::Next(e.to_string()))?;
        have
    } else {
        0
    };
    let total = resp.content_length().map(|l| l + base).unwrap_or(0);
    let file = if resumed {
        tokio::fs::OpenOptions::new().append(true).open(part).await
    } else {
        tokio::fs::File::create(part).await
    }
    .map_err(|e| Failure::Next(e.to_string()))?;
    let mut out = BufWriter::with_capacity(WRITE_BUF, file);
    let streamed = stream_body(&mut resp, &mut out, &mut h, base, total, progress, slow).await;
    // Flush even after a failure: the next attempt resumes from what was written.
    let flushed = out.flush().await.map_err(|e| Failure::Next(e.to_string()));
    streamed?;
    flushed?;
    Ok(hex::encode(h.finalize()))
}

async fn stream_body(
    resp: &mut reqwest::Response,
    out: &mut BufWriter<tokio::fs::File>,
    h: &mut Sha256,
    base: u64,
    total: u64,
    progress: &impl Fn(u64, u64),
    slow: Option<(u64, Duration)>,
) -> Result<(), Failure> {
    let broke = |e: String, done: u64| if done > base { Failure::Broken(e) } else { Failure::Next(e) };
    let mut done = base;
    let (mut since, mut at) = (Instant::now(), base);
    loop {
        let next = match slow {
            Some((_, window)) => match tokio::time::timeout(window, resp.chunk()).await {
                Ok(r) => r,
                Err(_) => return Err(Failure::Next("too slow: no data".into())),
            },
            None => resp.chunk().await,
        };
        let chunk = match next {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => return Err(broke(e.to_string(), done)),
        };
        out.write_all(&chunk).await.map_err(|e| Failure::Next(e.to_string()))?;
        h.update(&chunk);
        done += chunk.len() as u64;
        progress(done, total);
        if let Some((min_rate, window)) = slow {
            let elapsed = since.elapsed();
            if elapsed >= window {
                let rate = (done - at) as f64 / elapsed.as_secs_f64();
                if rate < min_rate as f64 {
                    return Err(Failure::Next(format!("too slow: {:.0} KiB/s", rate / 1024.0)));
                }
                (since, at) = (Instant::now(), done);
            }
        }
    }
    if total > 0 && done < total {
        return Err(broke(format!("connection closed at {done} of {total} bytes"), done));
    }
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

    #[test]
    fn hugging_face_urls_have_a_mirror() {
        assert_eq!(
            mirror_of("https://huggingface.co/a/b/resolve/main/m.gguf").as_deref(),
            Some("https://hf-mirror.com/a/b/resolve/main/m.gguf")
        );
        assert_eq!(mirror_of("https://github.com/x/y.zip"), None);
        assert_eq!(mirror_of(r"E:\m.gguf"), None);
    }

    #[tokio::test]
    async fn a_failed_source_falls_back_to_the_next() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let mut bad = mockito::Server::new_async().await;
        let b = bad.mock("GET", "/m.gguf").with_status(503).create_async().await;
        let mut good = mockito::Server::new_async().await;
        let g = good.mock("GET", "/m.gguf").with_body("model").create_async().await;
        let urls = [format!("{}/m.gguf", bad.url()), format!("{}/m.gguf", good.url())];
        download_first(&urls, &dest, Some(&sha256_hex(b"model")), |_, _| {}).await.unwrap();
        b.assert_async().await;
        g.assert_async().await;
        assert_eq!(std::fs::read(&dest).unwrap(), b"model");
    }

    #[tokio::test]
    async fn the_first_working_source_is_the_only_one_used() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let mut one = mockito::Server::new_async().await;
        let a = one.mock("GET", "/m.gguf").with_body("model").create_async().await;
        let mut two = mockito::Server::new_async().await;
        let b = two.mock("GET", "/m.gguf").expect(0).create_async().await;
        let urls = [format!("{}/m.gguf", one.url()), format!("{}/m.gguf", two.url())];
        download_first(&urls, &dest, None, |_, _| {}).await.unwrap();
        a.assert_async().await;
        b.assert_async().await;
    }

    /// Test server for `body`: connection i sends at most `cuts[i]` body bytes
    /// (then closes; later connections send everything), 1 KiB per `delay`.
    /// Records the Range start of every request.
    struct Flaky {
        url: String,
        starts: Arc<Mutex<Vec<u64>>>,
    }

    async fn flaky(body: &[u8], cuts: Vec<usize>, delay: std::time::Duration) -> Flaky {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/m.gguf", listener.local_addr().unwrap());
        let starts = Arc::new(Mutex::new(Vec::new()));
        let (body, seen) = (body.to_vec(), starts.clone());
        tokio::spawn(async move {
            for i in 0.. {
                let Ok((mut s, _)) = listener.accept().await else { return };
                let cut = cuts.get(i).copied().unwrap_or(usize::MAX);
                let (body, seen) = (body.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&req).to_lowercase();
                    let start = text
                        .lines()
                        .find_map(|l| l.strip_prefix("range: bytes="))
                        .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok())
                        .unwrap_or(0);
                    seen.lock().unwrap().push(start as u64);
                    let rest = &body[start..];
                    let head = if start > 0 {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
                            rest.len(),
                            body.len() - 1,
                            body.len()
                        )
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rest.len())
                    };
                    if s.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    for c in rest[..rest.len().min(cut)].chunks(1024) {
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        if s.write_all(c).await.is_err() {
                            return;
                        }
                    }
                    let _ = s.flush().await;
                });
            }
        });
        Flaky { url, starts }
    }

    fn body(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn quick() -> Policy {
        Policy {
            retries: 3,
            backoff: std::time::Duration::from_millis(10),
            min_rate: 64 * 1024,
            rate_window: std::time::Duration::from_millis(500),
        }
    }

    #[tokio::test]
    async fn a_broken_stream_resumes_from_the_same_source() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let data = body(8000);
        let a = flaky(&data, vec![3000], std::time::Duration::ZERO).await;
        let mut other = mockito::Server::new_async().await;
        let never = other.mock("GET", "/m.gguf").expect(0).create_async().await;
        let urls = [a.url.clone(), format!("{}/m.gguf", other.url())];
        download_first_with(&urls, &dest, Some(&sha256_hex(&data)), |_, _| {}, quick()).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert_eq!(*a.starts.lock().unwrap(), vec![0, 3000]);
        never.assert_async().await;
    }

    #[tokio::test]
    async fn retries_on_one_source_are_bounded() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let data = body(8000);
        let a = flaky(&data, vec![1000; 10], std::time::Duration::ZERO).await;
        let b = flaky(&data, vec![], std::time::Duration::ZERO).await;
        download_first_with(&[a.url.clone(), b.url.clone()], &dest, Some(&sha256_hex(&data)), |_, _| {}, quick())
            .await
            .unwrap();
        assert_eq!(*a.starts.lock().unwrap(), vec![0, 1000, 2000, 3000], "one try plus three retries");
        assert_eq!(*b.starts.lock().unwrap(), vec![4000], "the next source resumes");
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn a_source_that_sends_nothing_is_not_retried() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let data = body(8000);
        let a = flaky(&data, vec![0; 10], std::time::Duration::ZERO).await;
        let b = flaky(&data, vec![], std::time::Duration::ZERO).await;
        download_first_with(&[a.url.clone(), b.url.clone()], &dest, None, |_, _| {}, quick()).await.unwrap();
        assert_eq!(a.starts.lock().unwrap().len(), 1);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn a_slow_source_hands_over_to_the_next() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let data = body(8000);
        let slow = flaky(&data, vec![], std::time::Duration::from_millis(300)).await;
        let fast = flaky(&data, vec![], std::time::Duration::ZERO).await;
        download_first_with(&[slow.url.clone(), fast.url.clone()], &dest, Some(&sha256_hex(&data)), |_, _| {}, quick())
            .await
            .unwrap();
        assert_eq!(slow.starts.lock().unwrap().len(), 1, "a slow source is not retried");
        let resumed_at = fast.starts.lock().unwrap()[0];
        assert!(resumed_at > 0 && resumed_at < 8000, "the fast source resumes the slow one's file: {resumed_at}");
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn the_last_source_is_never_dropped_for_being_slow() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("m.gguf");
        let data = body(4000);
        let slow = flaky(&data, vec![], std::time::Duration::from_millis(300)).await;
        download_first_with(&[slow.url.clone()], &dest, Some(&sha256_hex(&data)), |_, _| {}, quick()).await.unwrap();
        assert_eq!(*slow.starts.lock().unwrap(), vec![0]);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
    }

    #[tokio::test]
    async fn all_sources_failing_reports_each() {
        let d = tempfile::tempdir().unwrap();
        let mut bad = mockito::Server::new_async().await;
        let _m = bad.mock("GET", "/m.gguf").with_status(404).expect(2).create_async().await;
        let u = format!("{}/m.gguf", bad.url());
        let e = download_first(&[u.clone(), u], &d.path().join("m"), None, |_, _| {}).await.unwrap_err();
        assert_eq!(e.matches("404").count(), 2, "{e}");
    }

    /// Live: fetches the pinned R2T2 mmproj (642 MB) from Hugging Face with
    /// the mirror as fallback into `VPROMPT_LIVE_DIR`, and prints the rate.
    #[tokio::test]
    #[ignore]
    async fn live_download_pinned_file() {
        use crate::local::models::{HF_R2T2_MMPROJ, known_source};
        let dir = std::path::PathBuf::from(std::env::var("VPROMPT_LIVE_DIR").expect("VPROMPT_LIVE_DIR"));
        let pin = known_source(HF_R2T2_MMPROJ).unwrap();
        let urls = [HF_R2T2_MMPROJ.to_string(), mirror_of(HF_R2T2_MMPROJ).unwrap()];
        let dest = dir.join("mmproj.gguf");
        let t = std::time::Instant::now();
        download_first(&urls, &dest, Some(pin.sha256), |_, _| {}).await.unwrap();
        let s = t.elapsed().as_secs_f64();
        println!("{} bytes in {s:.0} s = {:.1} MiB/s", pin.size, pin.size as f64 / s / 1048576.0);
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), pin.size);
    }
}
