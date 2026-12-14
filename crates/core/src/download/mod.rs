//! File sync: Mojang and distribution index processors, download engine
//! and the full repair flow.

mod distro;
mod engine;
mod mojang;
mod repair;

pub use distro::{
    is_forge_gradle3, load_mod_loader_version_json, post_download, validate_distribution,
};
pub use engine::{
    DownloadConfig, Downloader, FileOutcome, QueueOutcome, download_client, expected_download_size,
};
pub use mojang::{
    ASSET_RESOURCE_ENDPOINT, LAUNCHER_JSON_ENDPOINT, LibraryRule, MojangAssets, MojangEndpoints,
    MojangIndexProcessor, RuleOs, VERSION_MANIFEST_ENDPOINT, is_library_compatible,
    load_content_with_remote_fallback, natives_arch, validate_library_natives,
    validate_library_rules,
};
pub use repair::{FullRepair, RepairEvent, full_repair};

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::Digest;

use crate::http::HttpError;
use crate::lang;

/// Hash algorithm of an [`Asset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgo {
    Sha1,
    Sha256,
    Sha512,
    Md5,
}

impl HashAlgo {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Sha512 => "sha512",
            Self::Md5 => "md5",
        }
    }

    /// SHA-256 and SHA-512. A downloaded file that fails a strong hash is
    /// an error and is never kept; MD5 and SHA-1 warn and keep
    /// (the next run downloads the file again).
    pub fn is_strong(self) -> bool {
        matches!(self, Self::Sha256 | Self::Sha512)
    }

    /// Length of the hex digest.
    pub fn hex_len(self) -> usize {
        match self {
            Self::Md5 => 32,
            Self::Sha1 => 40,
            Self::Sha256 => 64,
            Self::Sha512 => 128,
        }
    }
}

/// A file to check and maybe download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub id: String,
    /// Lower-case hex; `None` means only existence is checked.
    pub hash: Option<String>,
    pub algo: HashAlgo,
    /// Declared size in bytes, used for progress.
    pub size: u64,
    pub url: String,
    pub path: PathBuf,
}

/// Incremental hasher for any [`HashAlgo`].
pub(crate) enum Hasher {
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha512(sha2::Sha512),
    Md5(md5::Md5),
}

impl Hasher {
    pub(crate) fn new(algo: HashAlgo) -> Self {
        match algo {
            HashAlgo::Sha1 => Self::Sha1(sha1::Sha1::new()),
            HashAlgo::Sha256 => Self::Sha256(sha2::Sha256::new()),
            HashAlgo::Sha512 => Self::Sha512(sha2::Sha512::new()),
            HashAlgo::Md5 => Self::Md5(md5::Md5::new()),
        }
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha1(h) => h.update(data),
            Self::Sha256(h) => h.update(data),
            Self::Sha512(h) => h.update(data),
            Self::Md5(h) => h.update(data),
        }
    }

    /// Lower-case hex digest.
    pub(crate) fn finish(self) -> String {
        match self {
            Self::Sha1(h) => to_hex(&h.finalize()),
            Self::Sha256(h) => to_hex(&h.finalize()),
            Self::Sha512(h) => to_hex(&h.finalize()),
            Self::Md5(h) => to_hex(&h.finalize()),
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Hash of a byte slice, lower-case hex (`calculateHashByBuffer`).
pub fn hash_bytes(data: &[u8], algo: HashAlgo) -> String {
    let mut h = Hasher::new(algo);
    h.update(data);
    h.finish()
}

/// Streamed hash of a file, lower-case hex (`calculateHash`). Blocking.
pub fn hash_file(path: &Path, algo: HashAlgo) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut h = Hasher::new(algo);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finish());
        }
        h.update(&buf[..n]);
    }
}

/// Compares hex hashes ignoring case.
///
/// Compared case-insensitively, so an upper-case hash in an index still
/// matches.
pub fn hash_matches(actual: &str, expected: &str) -> bool {
    actual.eq_ignore_ascii_case(expected)
}

/// `validateLocalFile`: the file exists and, when `hash` is given, matches it.
/// Read errors give `false`. Blocking.
pub fn validate_local_file_blocking(path: &Path, algo: HashAlgo, hash: Option<&str>) -> bool {
    if !path.exists() {
        return false;
    }
    let Some(hash) = hash else { return true };
    match hash_file(path, algo) {
        Ok(actual) => hash_matches(&actual, hash),
        Err(e) => {
            tracing::error!("Failed to hash {}: {e}", path.display());
            false
        }
    }
}

/// [`validate_local_file_blocking`] on the blocking pool.
pub async fn validate_local_file(path: &Path, algo: HashAlgo, hash: Option<&str>) -> bool {
    let path = path.to_path_buf();
    let hash = hash.map(str::to_owned);
    tokio::task::spawn_blocking(move || validate_local_file_blocking(&path, algo, hash.as_deref()))
        .await
        .unwrap_or(false)
}

/// Timeout of [`crate::http::client`], reported in displayable errors.
const HTTP_TIMEOUT_MS: u64 = 30_000;

/// Sync failure (`AssetGuardError` and the HTTP errors).
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Boxed to keep the error small.
    #[error(transparent)]
    Http(Box<HttpError>),
    /// The peer reset the connection (`ECONNRESET`).
    #[error("Read Error (ECONNRESET): {0}")]
    ConnectionReset(String),
    /// The read timed out after the given milliseconds.
    #[error("request to {url} timed out after {ms}ms")]
    Timeout { url: String, ms: u64 },
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    /// A file failed a strong (SHA-256 or SHA-512) hash after all attempts.
    #[error("{algo} mismatch for {url}: expected {expected}, got {actual}", algo = .algo.as_str())]
    HashMismatch {
        url: String,
        algo: HashAlgo,
        expected: String,
        actual: String,
    },
    #[error("Invalid version: {0}.")]
    InvalidVersion(String),
    #[error("Failed to download {0} json index.")]
    VersionJsonDownload(String),
    #[error("Unable to load version manifest and {0} json index does not exist locally.")]
    VersionJsonMissing(String),
    #[error("Failed to download {0} asset index.")]
    AssetIndexDownload(String),
    #[error("Failure while loading {path}: {message}")]
    LoadFailure { path: String, message: String },
    #[error("Invalid server id {0}")]
    InvalidServer(String),
    #[error("No mod loader found!")]
    NoModLoader,
    #[error("No mod loader version manifest module found!")]
    NoVersionManifestModule,
    #[error("Forge version is complex (changed).. launcher requires a patch.")]
    ForgeVersionComplex,
    /// A remote value would place a file outside its base directory.
    #[error("Unsafe path in remote data: {0}")]
    UnsafePath(String),
    #[error("{0}")]
    Other(String),
}

impl From<HttpError> for SyncError {
    fn from(e: HttpError) -> Self {
        Self::Http(Box::new(e))
    }
}

impl SyncError {
    /// The HTTP error, if this is one.
    pub fn http(&self) -> Option<&HttpError> {
        match self {
            Self::Http(e) => Some(e),
            _ => None,
        }
    }

    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Text for the UI (`parseError`); `None` means "see console".
    pub fn displayable(&self) -> Option<String> {
        match self {
            Self::Http(e) => Some(match e.as_ref() {
                HttpError::Status { code, .. } => {
                    format!("Error during request (HTTP Response {code})")
                }
                HttpError::Timeout { .. } => format!("Request timed out ({HTTP_TIMEOUT_MS}ms)."),
                HttpError::Parse { .. } => {
                    "Request received unexepected body (Parse Error).".to_owned()
                }
                HttpError::Request { message, .. } => {
                    format!("Request received no response ({message}).")
                }
            }),
            Self::Timeout { ms, .. } => Some(format!("Request timed out ({ms}ms).")),
            Self::ConnectionReset(message) => Some(format!("Read Error (ECONNRESET): {message}.")),
            Self::Io { source, .. } if source.kind() == std::io::ErrorKind::ConnectionReset => {
                Some(format!("Read Error (ECONNRESET): {source}."))
            }
            Self::HashMismatch { url, .. } => Some(lang::query_js(
                if url.starts_with(crate::modrinth::CDN_PREFIX) {
                    "landing.dlAsync.modsPinMismatch"
                } else {
                    "landing.dlAsync.fileHashMismatch"
                },
                &[],
            )),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_string_mapping() {
        assert_eq!(HashAlgo::Sha1.as_str(), "sha1");
        assert_eq!(HashAlgo::Md5.as_str(), "md5");
        assert_eq!(
            serde_json::to_string(&HashAlgo::Sha256).unwrap(),
            "\"sha256\""
        );
    }

    #[test]
    fn hashes_bytes_and_files() {
        assert_eq!(
            hash_bytes(b"hello", HashAlgo::Md5),
            "5d41402abc4b2a76b9719d911017c592"
        );
        assert_eq!(
            hash_bytes(b"hello", HashAlgo::Sha1),
            "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"
        );
        assert_eq!(
            hash_bytes(b"hello", HashAlgo::Sha512),
            "9b71d224bd62f3785d96d46ad3ea3d73319bfbc2890caadae2dff72519673ca72323c3d99ba5c11d7c7acc6e14b8c5da0c4663475c2e5c3adef46f73bcdec043"
        );
        assert_eq!(
            hash_bytes(b"hello", HashAlgo::Sha256),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        std::fs::write(&f, "hello").unwrap();
        assert_eq!(
            hash_file(&f, HashAlgo::Md5).unwrap(),
            "5d41402abc4b2a76b9719d911017c592"
        );
    }

    #[tokio::test]
    async fn validates_local_files() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        assert!(!validate_local_file(&f, HashAlgo::Md5, None).await);
        std::fs::write(&f, "hello").unwrap();
        assert!(validate_local_file(&f, HashAlgo::Md5, None).await);
        assert!(
            validate_local_file(&f, HashAlgo::Md5, Some("5d41402abc4b2a76b9719d911017c592")).await
        );
        assert!(
            validate_local_file(&f, HashAlgo::Md5, Some("5D41402ABC4B2A76B9719D911017C592")).await
        );
        assert!(!validate_local_file(&f, HashAlgo::Md5, Some("00")).await);
        // A directory "exists" but cannot be hashed.
        assert!(validate_local_file(tmp.path(), HashAlgo::Md5, None).await);
        assert!(!validate_local_file(tmp.path(), HashAlgo::Md5, Some("00")).await);
    }

    #[test]
    fn hash_mismatch_is_displayable() {
        let e = |url: &str| SyncError::HashMismatch {
            url: url.into(),
            algo: HashAlgo::Sha512,
            expected: "a".into(),
            actual: "b".into(),
        };
        assert_eq!(
            e("https://x/y").displayable().unwrap(),
            "Файл не совпал с контрольной суммой"
        );
        assert_eq!(
            e("https://cdn.modrinth.com/y").displayable().unwrap(),
            "Файл мода не совпал с контрольной суммой"
        );
    }

    #[test]
    fn displayable_texts() {
        let status = SyncError::from(HttpError::Status {
            code: 404,
            message: "Not Found".into(),
            body: None,
            url: "u".into(),
        });
        assert_eq!(
            status.displayable().unwrap(),
            "Error during request (HTTP Response 404)"
        );
        let parse = SyncError::from(HttpError::Parse {
            message: "x".into(),
            url: "u".into(),
        });
        assert_eq!(
            parse.displayable().unwrap(),
            "Request received unexepected body (Parse Error)."
        );
        let timeout = SyncError::Timeout {
            url: "u".into(),
            ms: 500,
        };
        assert_eq!(timeout.displayable().unwrap(), "Request timed out (500ms).");
        let reset = SyncError::ConnectionReset("socket hang up".into());
        assert_eq!(
            reset.displayable().unwrap(),
            "Read Error (ECONNRESET): socket hang up."
        );
        assert_eq!(SyncError::NoModLoader.displayable(), None);
        assert_eq!(SyncError::InvalidServer("x".into()).displayable(), None);
    }
}
