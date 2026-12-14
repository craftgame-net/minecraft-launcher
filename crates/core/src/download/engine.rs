//! Download engine.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt};
use tokio::io::AsyncWriteExt;

use super::{Asset, HashAlgo, Hasher, SyncError, hash_matches};
use crate::http::HttpError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest pause between two reads of a body.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Client for file downloads: no total timeout, but connect and read
/// timeouts, so a stalled socket cannot hang forever.
pub fn download_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(crate::http::user_agent())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .build()
            .expect("failed to build the download client")
    })
}

/// Engine settings.
#[derive(Debug, Clone)]
pub struct DownloadConfig {
    /// Parallel downloads in a queue.
    pub concurrency: usize,
    /// Retries after the first attempt (10 by default, so 11 attempts).
    pub max_retries: u32,
    /// First retry delay; doubles per retry up to `retry_max_delay`.
    pub retry_base_delay: Duration,
    pub retry_max_delay: Duration,
    /// Extra downloads when the received file fails its hash check.
    pub hash_retries: u32,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            concurrency: 15,
            max_retries: 10,
            retry_base_delay: Duration::from_secs(1),
            retry_max_delay: Duration::from_secs(8),
            hash_retries: 1,
        }
    }
}

impl DownloadConfig {
    fn retry_delay(&self, retry: u32) -> Duration {
        let factor = 1u32 << retry.saturating_sub(1).min(16);
        self.retry_base_delay
            .saturating_mul(factor)
            .min(self.retry_max_delay)
    }
}

/// Result of one file download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileOutcome {
    /// Bytes received by the successful attempt.
    pub bytes: u64,
    /// `None` without an expected hash, else whether it matched.
    pub hash_ok: Option<bool>,
    /// Attempts made, the successful one included.
    pub attempts: u32,
}

/// Result of [`Downloader::download_queue`], in input order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueOutcome {
    pub files: Vec<FileOutcome>,
}

/// Sum of declared sizes (`getExpectedDownloadSize`).
pub fn expected_download_size(assets: &[Asset]) -> u64 {
    assets.iter().map(|a| a.size).sum()
}

struct AttemptError {
    retryable: bool,
    error: SyncError,
}

impl AttemptError {
    fn fatal(error: SyncError) -> Self {
        Self {
            retryable: false,
            error,
        }
    }
    fn retry(error: SyncError) -> Self {
        Self {
            retryable: true,
            error,
        }
    }
}

fn is_connection_reset(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && io.kind() == std::io::ErrorKind::ConnectionReset
        {
            return true;
        }
        cur = e.source();
    }
    false
}

fn map_reqwest(err: reqwest::Error, url: &str) -> SyncError {
    if is_connection_reset(&err) {
        SyncError::ConnectionReset(err.to_string())
    } else if err.is_timeout() {
        SyncError::Timeout {
            url: url.to_owned(),
            ms: READ_TIMEOUT.as_millis() as u64,
        }
    } else {
        HttpError::Request {
            code: crate::http::RequestCode::of(&err),
            message: err.to_string(),
            url: url.to_owned(),
        }
        .into()
    }
}

/// Temp path next to the target: `<name>.part`.
fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

/// Downloads files with retries and bounded concurrency.
#[derive(Debug, Clone)]
pub struct Downloader {
    client: reqwest::Client,
    config: DownloadConfig,
}

impl Default for Downloader {
    fn default() -> Self {
        Self::new(download_client().clone(), DownloadConfig::default())
    }
}

impl Downloader {
    pub fn new(client: reqwest::Client, config: DownloadConfig) -> Self {
        Self { client, config }
    }

    pub fn config(&self) -> &DownloadConfig {
        &self.config
    }

    /// Downloads `url` to `path` (`downloadFile`).
    ///
    /// `on_progress(transferred, total)` reports this attempt's bytes and
    /// the Content-Length (0 if absent); a retry first reports `(0, 0)`.
    ///
    /// Robustness, all keeping the final file names:
    /// - the body goes to `<path>.part` and is renamed over `path` only when
    ///   complete, so a partial file never passes as valid;
    /// - errors in the middle of the body are retried, not only failed requests;
    /// - retries back off exponentially instead of a constant 1 s;
    /// - with `expected`, the received bytes are hashed; a mismatch is
    ///   downloaded again `hash_retries` times, then kept with a warning
    ///   and reported in [`FileOutcome::hash_ok`];
    /// - with a strong hash ([`HashAlgo::is_strong`]) the last mismatch is an
    ///   error ([`SyncError::HashMismatch`]) and the file is not kept.
    ///
    /// HTTP error statuses are not retried.
    pub async fn download_file(
        &self,
        url: &str,
        path: &Path,
        expected: Option<(HashAlgo, &str)>,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<FileOutcome, SyncError> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| SyncError::io(format!("Failed to create {}", parent.display()), e))?;
        }
        let part = part_path(path);
        let mut retry = 0u32;
        let mut hash_retries = 0u32;
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            let result = self
                .attempt(url, &part, expected.map(|(a, _)| a), &mut on_progress)
                .await;
            match result {
                Ok((bytes, digest)) => {
                    let digest_text = digest.clone();
                    let hash_ok = match (expected, digest) {
                        (Some((_, want)), Some(got)) => Some(hash_matches(&got, want)),
                        _ => None,
                    };
                    if hash_ok == Some(false) {
                        if hash_retries < self.config.hash_retries {
                            hash_retries += 1;
                            tracing::warn!("Hash mismatch for {url}, downloading again.");
                            on_progress(0, 0);
                            continue;
                        }
                        if let (Some((algo, want)), Some(got)) = (expected, &digest_text)
                            && algo.is_strong()
                        {
                            let _ = tokio::fs::remove_file(&part).await;
                            return Err(SyncError::HashMismatch {
                                url: url.to_owned(),
                                algo,
                                expected: want.to_owned(),
                                actual: got.clone(),
                            });
                        }
                        tracing::warn!("Hashes do not match, {} may be corrupted.", path.display());
                    }
                    tokio::fs::rename(&part, path).await.map_err(|e| {
                        SyncError::io(format!("Failed to move {} into place", part.display()), e)
                    })?;
                    return Ok(FileOutcome {
                        bytes,
                        hash_ok,
                        attempts,
                    });
                }
                Err(e) if e.retryable && retry < self.config.max_retries => {
                    retry += 1;
                    tracing::debug!("Download of {url} failed: {}", e.error);
                    tracing::info!("Retry attempt #{retry} for {url}.");
                    on_progress(0, 0);
                    tokio::time::sleep(self.config.retry_delay(retry)).await;
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&part).await;
                    tracing::error!("Download of {url} failed: {}", e.error);
                    return Err(e.error);
                }
            }
        }
    }

    async fn attempt(
        &self,
        url: &str,
        part: &Path,
        algo: Option<HashAlgo>,
        on_progress: &mut impl FnMut(u64, u64),
    ) -> Result<(u64, Option<String>), AttemptError> {
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| AttemptError::retry(map_reqwest(e, url)))?;
        let status = response.status();
        if !status.is_success() {
            return Err(AttemptError::fatal(
                HttpError::Status {
                    code: status.as_u16(),
                    message: status.canonical_reason().unwrap_or("").to_owned(),
                    body: None,
                    url: url.to_owned(),
                }
                .into(),
            ));
        }
        let total = response.content_length().unwrap_or(0);
        let io_err = |e| {
            AttemptError::fatal(SyncError::io(
                format!("Failed to write {}", part.display()),
                e,
            ))
        };
        let mut file = tokio::fs::File::create(part).await.map_err(io_err)?;
        let mut hasher = algo.map(Hasher::new);
        let mut transferred = 0u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| AttemptError::retry(map_reqwest(e, url)))?
        {
            file.write_all(&chunk).await.map_err(io_err)?;
            if let Some(h) = hasher.as_mut() {
                h.update(&chunk);
            }
            transferred += chunk.len() as u64;
            on_progress(transferred, total);
        }
        file.flush().await.map_err(io_err)?;
        drop(file);
        if total > 0 && transferred != total {
            return Err(AttemptError::retry(
                HttpError::Request {
                    code: crate::http::RequestCode::Reset,
                    message: format!("body ended after {transferred} of {total} bytes"),
                    url: url.to_owned(),
                }
                .into(),
            ));
        }
        Ok((transferred, hasher.map(Hasher::finish)))
    }

    /// One file of [`Self::download_queue`]. A named method (not a closure)
    /// so the future is `Send` for any borrow lifetimes.
    async fn download_queue_item(
        &self,
        i: usize,
        asset: &Asset,
        received: &AtomicU64,
        per_file: &[AtomicU64],
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<(usize, FileOutcome), SyncError> {
        let expected = asset.hash.as_deref().map(|h| (asset.algo, h));
        let progress = |transferred: u64, _total: u64| {
            let prev = per_file[i].swap(transferred, Ordering::SeqCst);
            let now = if transferred >= prev {
                received.fetch_add(transferred - prev, Ordering::SeqCst) + (transferred - prev)
            } else {
                received.fetch_sub(prev - transferred, Ordering::SeqCst) - (prev - transferred)
            };
            on_progress(now);
        };
        self.download_file(&asset.url, &asset.path, expected, progress)
            .await
            .map(|o| (i, o))
    }

    /// Downloads all assets, `concurrency` at a time, in list order
    /// (`downloadQueue`).
    ///
    /// `on_progress(received)` gets the bytes received so far over all
    /// files; it can go down when a file restarts. The first failure stops
    /// the queue and cancels the other downloads.
    /// Callers should pass assets with unique paths.
    pub async fn download_queue(
        &self,
        assets: &[Asset],
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<QueueOutcome, SyncError> {
        let received = AtomicU64::new(0);
        let per_file: Vec<AtomicU64> = assets.iter().map(|_| AtomicU64::new(0)).collect();
        let received = &received;
        let per_file = &per_file;
        // Collected first: a lazy `map` closure kept across the await trips a
        // rustc higher-ranked lifetime bug when the future must be `Send`.
        let items: Vec<_> = assets
            .iter()
            .enumerate()
            .map(|(i, asset)| self.download_queue_item(i, asset, received, per_file, on_progress))
            .collect();
        let mut files: Vec<(usize, FileOutcome)> = futures_util::stream::iter(items)
            .buffer_unordered(self.config.concurrency.max(1))
            .try_collect()
            .await?;
        files.sort_by_key(|(i, _)| *i);
        Ok(QueueOutcome {
            files: files.into_iter().map(|(_, o)| o).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distribution::test_server::{Reply, serve};
    use std::sync::Mutex;

    fn fast() -> Downloader {
        Downloader::new(
            download_client().clone(),
            DownloadConfig {
                retry_base_delay: Duration::ZERO,
                ..DownloadConfig::default()
            },
        )
    }

    fn asset(size: u64) -> Asset {
        Asset {
            id: "a".into(),
            hash: None,
            algo: HashAlgo::Md5,
            size,
            url: String::new(),
            path: PathBuf::new(),
        }
    }

    #[test]
    fn expected_download_size_sums_asset_sizes() {
        assert_eq!(expected_download_size(&[asset(1), asset(2), asset(3)]), 6);
        assert_eq!(expected_download_size(&[]), 0);
    }

    #[test]
    fn retry_delay_backs_off() {
        let c = DownloadConfig::default();
        assert_eq!(c.retry_delay(1), Duration::from_secs(1));
        assert_eq!(c.retry_delay(2), Duration::from_secs(2));
        assert_eq!(c.retry_delay(4), Duration::from_secs(8));
        assert_eq!(c.retry_delay(10), Duration::from_secs(8));
    }

    #[tokio::test]
    async fn successful_download_does_not_retry() {
        let srv = serve(|_, _| Reply::Ok(200, b"hello".to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub/file");
        let events = Mutex::new(Vec::new());
        let out = fast()
            .download_file(&format!("{}/file", srv.base), &path, None, |t, total| {
                events.lock().unwrap().push((t, total))
            })
            .await
            .unwrap();
        assert_eq!(
            out,
            FileOutcome {
                bytes: 5,
                hash_ok: None,
                attempts: 1
            }
        );
        assert_eq!(srv.hits(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
        assert!(!part_path(&path).exists());
        assert_eq!(events.lock().unwrap().last(), Some(&(5, 5)));
    }

    #[tokio::test]
    async fn network_failure_is_retried_once_then_succeeds() {
        let srv = serve(|_, n| {
            if n == 0 {
                Reply::Drop
            } else {
                Reply::Ok(200, b"hello".to_vec())
            }
        })
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let out = fast()
            .download_file(&format!("{}/file", srv.base), &path, None, |_, _| {})
            .await
            .unwrap();
        assert_eq!(out.attempts, 2);
        assert_eq!(srv.hits(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
    }

    #[tokio::test]
    async fn http_error_response_is_not_retried() {
        let srv = serve(|_, _| Reply::Ok(500, b"Error".to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let err = fast()
            .download_file(&format!("{}/file", srv.base), &path, None, |_, _| {})
            .await
            .unwrap_err();
        assert_eq!(err.http().and_then(HttpError::status), Some(500));
        assert!(err.to_string().starts_with("Response code 500"));
        assert_eq!(srv.hits(), 1);
        assert!(!path.exists());
        assert!(!part_path(&path).exists());
    }

    #[tokio::test]
    async fn stream_reset_mid_body_is_retryable() {
        let srv = serve(|_, n| {
            if n == 0 {
                Reply::Truncated {
                    len: 5,
                    partial: b"par".to_vec(),
                }
            } else {
                Reply::Ok(200, b"hello".to_vec())
            }
        })
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let events = Mutex::new(Vec::new());
        let out = fast()
            .download_file(&format!("{}/file", srv.base), &path, None, |t, total| {
                events.lock().unwrap().push((t, total))
            })
            .await
            .unwrap();
        assert_eq!(out.attempts, 2);
        assert_eq!(srv.hits(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
        assert!(events.lock().unwrap().contains(&(0, 0)));
    }

    #[tokio::test]
    async fn retries_are_exhausted_after_max_retries() {
        let srv = serve(|_, _| Reply::Drop).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let err = fast()
            .download_file(&format!("{}/file", srv.base), &path, None, |_, _| {})
            .await
            .unwrap_err();
        assert!(
            matches!(err.http(), Some(HttpError::Request { .. })),
            "{err:?}"
        );
        assert_eq!(srv.hits(), 11);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn hash_mismatch_downloads_again_then_keeps_the_file() {
        let srv = serve(|_, _| Reply::Ok(200, b"hello".to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let url = format!("{}/file", srv.base);
        let d = fast();
        let ok = d
            .download_file(
                &url,
                &path,
                Some((HashAlgo::Md5, "5D41402ABC4B2A76B9719D911017C592")),
                |_, _| {},
            )
            .await
            .unwrap();
        assert_eq!(ok.hash_ok, Some(true));
        assert_eq!(srv.hits(), 1);
        let bad = d
            .download_file(&url, &path, Some((HashAlgo::Md5, "00")), |_, _| {})
            .await
            .unwrap();
        assert_eq!(bad.hash_ok, Some(false));
        assert_eq!(bad.attempts, 2);
        assert!(path.exists());
    }

    #[tokio::test]
    async fn strong_hash_mismatch_is_an_error_and_keeps_nothing() {
        let srv = serve(|_, _| Reply::Ok(200, b"hello".to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let url = format!("{}/file", srv.base);
        let d = fast();
        for algo in [HashAlgo::Sha256, HashAlgo::Sha512] {
            let good = crate::download::hash_bytes(b"hello", algo);
            let ok = d
                .download_file(&url, &path, Some((algo, &good.to_uppercase())), |_, _| {})
                .await
                .unwrap();
            assert_eq!(ok.hash_ok, Some(true));
            std::fs::remove_file(&path).unwrap();
            let before = srv.hits();
            let err = d
                .download_file(&url, &path, Some((algo, "00")), |_, _| {})
                .await
                .unwrap_err();
            assert!(
                matches!(&err, SyncError::HashMismatch { algo: a, actual, .. } if *a == algo && *actual == good),
                "{err:?}"
            );
            // One extra download (hash_retries), then the error.
            assert_eq!(srv.hits() - before, 2);
            assert!(!path.exists());
            assert!(!part_path(&path).exists());
        }
    }

    #[tokio::test]
    async fn queue_downloads_all_and_reports_progress() {
        let srv = serve(|path, _| Reply::Ok(200, path.as_bytes().to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let assets: Vec<Asset> = (0..40)
            .map(|i| Asset {
                id: format!("f{i}"),
                hash: None,
                algo: HashAlgo::Sha1,
                size: 0,
                url: format!("{}/f{i:02}", srv.base),
                path: tmp.path().join(format!("f{i}")),
            })
            .collect();
        let last = AtomicU64::new(0);
        let out = fast()
            .download_queue(&assets, &|r| last.store(r, Ordering::SeqCst))
            .await
            .unwrap();
        assert_eq!(out.files.len(), 40);
        assert_eq!(last.load(Ordering::SeqCst), 40 * 4);
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("f7")).unwrap(),
            "/f07"
        );
    }

    #[tokio::test]
    async fn queue_fails_on_first_error() {
        let srv = serve(|path, _| {
            if path == "/bad" {
                Reply::Ok(404, Vec::new())
            } else {
                Reply::Ok(200, b"x".to_vec())
            }
        })
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let mk = |name: &str| Asset {
            id: name.into(),
            hash: None,
            algo: HashAlgo::Sha1,
            size: 1,
            url: format!("{}/{name}", srv.base),
            path: tmp.path().join(name),
        };
        let err = fast()
            .download_queue(&[mk("good"), mk("bad")], &|_| {})
            .await
            .unwrap_err();
        assert_eq!(
            err.displayable().unwrap(),
            "Error during request (HTTP Response 404)"
        );
    }
}
