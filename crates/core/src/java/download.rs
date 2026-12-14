//! JDK download from Adoptium (Temurin) or Amazon (Corretto), with hash
//! check and extraction.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use md5::Md5;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{java_exec_from_root, launcher_runtime_dir};
use crate::distribution::JdkDistribution;
use crate::distribution::platform::{current_arch, current_platform};
use crate::http;

const MAX_ATTEMPTS: usize = 10;
/// Abort a download when no data arrives for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Whole-request limit for the archive (the shared client allows only 30 s).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Hash algorithm of a [`RemoteJdk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgo {
    Sha256,
    Md5,
}

/// A downloadable JDK archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteJdk {
    pub url: String,
    /// Expected size; Corretto takes it from `Content-Length`, which may be absent.
    pub size: Option<u64>,
    /// Archive file name.
    pub id: String,
    /// Lower-case hex digest.
    pub hash: String,
    pub algo: HashAlgo,
    /// Where the archive is saved: `<runtimeDir>/<id>`.
    pub path: PathBuf,
}

/// Failure of [`install_jdk`].
#[derive(Debug, thiserror::Error)]
pub enum JavaDownloadError {
    /// No JDK found for the platform (`landing.downloadJava.findJdkFailure`).
    #[error("no JDK {0} available for this platform")]
    NotFound(u32),
    #[error(transparent)]
    Http(Box<http::HttpError>),
    /// Hash mismatch (`landing.downloadJava.javaDownloadCorruptedError`).
    #[error("downloaded JDK is corrupted: expected {expected}, got {actual}")]
    Corrupted { expected: String, actual: String },
    #[error("failed to extract the JDK: {0}")]
    Extract(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<http::HttpError> for JavaDownloadError {
    fn from(e: http::HttpError) -> Self {
        Self::Http(Box::new(e))
    }
}

/// `arch` in vendor URLs: `aarch64` on arm64, else `x64`.
pub fn vendor_arch(arch: &str) -> &'static str {
    if arch == "arm64" { "aarch64" } else { "x64" }
}

/// Latest JDK of `major` for the running platform. Network or HTTP errors
/// are logged and give `None`.
pub async fn latest_open_jdk(
    major: u32,
    data_dir: &Path,
    distribution: Option<JdkDistribution>,
) -> Option<RemoteJdk> {
    let platform = current_platform();
    let distribution = distribution.unwrap_or_else(|| JdkDistribution::default_for(platform));
    let runtime = launcher_runtime_dir(data_dir, current_arch());
    let arch = vendor_arch(current_arch());
    match distribution {
        JdkDistribution::Temurin => latest_adoptium(major, platform, arch, &runtime).await,
        JdkDistribution::Corretto => latest_corretto(major, platform, arch, &runtime).await,
    }
}

/// Adoptium API URL for the latest assets of `major`.
pub fn adoptium_url(major: u32) -> String {
    format!("https://api.adoptium.net/v3/assets/latest/{major}/hotspot?vendor=eclipse")
}

#[derive(Debug, Deserialize)]
struct AdoptiumAsset {
    version: AdoptiumVersion,
    binary: AdoptiumBinary,
}

#[derive(Debug, Deserialize)]
struct AdoptiumVersion {
    major: u32,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    os: String,
    image_type: String,
    architecture: String,
    package: AdoptiumPackage,
}

#[derive(Debug, Deserialize)]
struct AdoptiumPackage {
    link: String,
    size: u64,
    name: String,
    checksum: String,
}

fn adoptium_os(platform: &str) -> &str {
    match platform {
        "win32" => "windows",
        "darwin" => "mac",
        "linux" => "linux",
        other => other,
    }
}

/// Picks the first matching JDK from an Adoptium response.
pub fn select_adoptium(
    json: &str,
    major: u32,
    platform: &str,
    arch: &str,
    runtime_dir: &Path,
) -> Option<RemoteJdk> {
    let assets: Vec<AdoptiumAsset> = match serde_json::from_str(json) {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("Unexpected Adoptium response: {e}");
            return None;
        }
    };
    if assets.is_empty() {
        tracing::error!("Adoptium returned no results for JDK {major}.");
        return None;
    }
    let os = adoptium_os(platform);
    let found = assets.into_iter().find(|a| {
        a.version.major == major
            && a.binary.os == os
            && a.binary.image_type == "jdk"
            && a.binary.architecture == arch
    });
    let Some(asset) = found else {
        tracing::error!("Failed to find a suitable JDK {major} for {os} {arch} on Adoptium.");
        return None;
    };
    let p = asset.binary.package;
    Some(RemoteJdk {
        url: p.link,
        size: Some(p.size),
        path: runtime_dir.join(&p.name),
        id: p.name,
        hash: p.checksum.to_lowercase(),
        algo: HashAlgo::Sha256,
    })
}

async fn latest_adoptium(
    major: u32,
    platform: &str,
    arch: &str,
    runtime_dir: &Path,
) -> Option<RemoteJdk> {
    match http::get_text(&adoptium_url(major)).await {
        Ok(text) => select_adoptium(&text, major, platform, arch, runtime_dir),
        Err(e) => {
            tracing::error!("Error while retrieving latest Adoptium JDK {major} binaries: {e}");
            None
        }
    }
}

/// Corretto download URL and checksum URL.
pub fn corretto_urls(major: u32, platform: &str, arch: &str) -> (String, String) {
    let (os, ext) = match platform {
        "win32" => ("windows", "zip"),
        "darwin" => ("macos", "tar.gz"),
        "linux" => ("linux", "tar.gz"),
        other => (other, "tar.gz"),
    };
    let file = format!("amazon-corretto-{major}-{arch}-{os}-jdk.{ext}");
    (
        format!("https://corretto.aws/downloads/latest/{file}"),
        format!("https://corretto.aws/downloads/latest_checksum/{file}"),
    )
}

async fn latest_corretto(
    major: u32,
    platform: &str,
    arch: &str,
    runtime_dir: &Path,
) -> Option<RemoteJdk> {
    let (url, md5_url) = corretto_urls(major, platform, arch);
    let head = match http::client().head(&url).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::error!(
                "Error while retrieving latest Corretto JDK {major}: status {}",
                r.status()
            );
            return None;
        }
        Err(e) => {
            tracing::error!("Error while retrieving latest Corretto JDK {major}: {e}");
            return None;
        }
    };
    if head.status().as_u16() != 200 {
        tracing::error!(
            "Error while retrieving latest Corretto JDK {major} (status {}).",
            head.status()
        );
        return None;
    }
    let size = head
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    let hash = match http::get_text(&md5_url).await {
        Ok(t) => t.trim().to_lowercase(),
        Err(e) => {
            tracing::error!("Error while retrieving the Corretto checksum: {e}");
            return None;
        }
    };
    let name = url.rsplit('/').next().unwrap_or_default().to_owned();
    Some(RemoteJdk {
        url,
        size,
        path: runtime_dir.join(&name),
        id: name,
        hash,
        algo: HashAlgo::Md5,
    })
}

/// Downloads the archive to `asset.path`, reporting `(received, total)`.
pub async fn download_archive(
    asset: &RemoteJdk,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<(), JavaDownloadError> {
    if let Some(parent) = asset.path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut last_err = None;
    for attempt in 1..=MAX_ATTEMPTS {
        match download_once(asset, &mut progress).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("JDK download attempt {attempt} failed: {e}");
                last_err = Some(e);
            }
        }
    }
    Err(last_err.expect("at least one attempt"))
}

async fn download_once(
    asset: &RemoteJdk,
    progress: &mut impl FnMut(u64, Option<u64>),
) -> Result<(), JavaDownloadError> {
    let url = asset.url.as_str();
    let request = http::client().get(url).timeout(DOWNLOAD_TIMEOUT);
    let mut response = request.send().await.map_err(|e| request_error(e, url))?;
    if !response.status().is_success() {
        return Err(http::HttpError::Status {
            code: response.status().as_u16(),
            message: response.status().canonical_reason().unwrap_or("").into(),
            body: None,
            url: url.into(),
        }
        .into());
    }
    let total = asset.size.or(response.content_length());
    let mut file = tokio::fs::File::create(&asset.path).await?;
    let mut received = 0u64;
    progress(0, total);
    loop {
        let chunk = tokio::time::timeout(IDLE_TIMEOUT, response.chunk())
            .await
            .map_err(|_| http::HttpError::Timeout { url: url.into() })?
            .map_err(|e| request_error(e, url))?;
        let Some(chunk) = chunk else { break };
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
        received += chunk.len() as u64;
        progress(received, total);
    }
    tokio::io::AsyncWriteExt::flush(&mut file).await?;
    Ok(())
}

fn request_error(e: reqwest::Error, url: &str) -> http::HttpError {
    if e.is_timeout() {
        http::HttpError::Timeout { url: url.into() }
    } else {
        http::HttpError::Request {
            code: http::RequestCode::of(&e),
            message: e.to_string(),
            url: url.into(),
        }
    }
}

/// Lower-case hex digest of a file.
pub fn file_hash(path: &Path, algo: HashAlgo) -> std::io::Result<String> {
    fn run<D: Digest>(mut file: File) -> std::io::Result<String> {
        let mut hasher = D::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                return Ok(hex::encode(hasher.finalize()));
            }
            hasher.update(&buf[..n]);
        }
    }
    let file = File::open(path)?;
    match algo {
        HashAlgo::Sha256 => run::<Sha256>(file),
        HashAlgo::Md5 => run::<Md5>(file),
    }
}

/// Checks the archive hash.
///
/// The hash is always checked.
pub fn verify_archive(asset: &RemoteJdk) -> Result<(), JavaDownloadError> {
    let actual = file_hash(&asset.path, asset.algo)?;
    if !actual.eq_ignore_ascii_case(&asset.hash) {
        return Err(JavaDownloadError::Corrupted {
            expected: asset.hash.clone(),
            actual,
        });
    }
    Ok(())
}

/// Extracts a `.zip` or `.tar.gz` next to itself, deletes it and returns the
/// Java executable inside the extracted root.
///
/// Zip errors are returned. Entries escaping the directory are rejected.
pub fn extract_jdk(archive: &Path, platform: &str) -> Result<PathBuf, JavaDownloadError> {
    let dir = archive.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = archive.to_string_lossy();
    let root = if name.ends_with("zip") {
        extract_zip(archive, &dir)?
    } else {
        extract_tar_gz(archive, &dir)?
    };
    std::fs::remove_file(archive)?;
    Ok(java_exec_from_root(&dir.join(root), platform))
}

fn first_component(name: &Path) -> Option<String> {
    name.components().find_map(|c| match c {
        Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
        _ => None,
    })
}

fn extract_zip(archive: &Path, dir: &Path) -> Result<String, JavaDownloadError> {
    let err = |e: zip::result::ZipError| JavaDownloadError::Extract(e.to_string());
    let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(err)?;
    let mut root = None;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(err)?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(JavaDownloadError::Extract(format!(
                "unsafe entry {:?}",
                entry.name().unwrap_or_default()
            )));
        };
        if root.is_none() {
            root = first_component(&rel);
        }
        let out = dir.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = File::create(&out)?;
        std::io::copy(&mut entry, &mut file)?;
        file.flush()?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o7777))?;
        }
    }
    root.ok_or_else(|| JavaDownloadError::Extract("empty archive".into()))
}

fn extract_tar_gz(archive: &Path, dir: &Path) -> Result<String, JavaDownloadError> {
    let gz = flate2::read::GzDecoder::new(File::open(archive)?);
    let mut tar = tar::Archive::new(gz);
    let mut root = None;
    for entry in tar.entries()? {
        let mut entry = entry?;
        if root.is_none() {
            root = first_component(&entry.path()?);
        }
        if !entry.unpack_in(dir)? {
            return Err(JavaDownloadError::Extract(format!(
                "unsafe entry {}",
                entry.path()?.display()
            )));
        }
    }
    root.ok_or_else(|| JavaDownloadError::Extract("empty archive".into()))
}

/// Downloads, verifies and extracts `asset`; returns the Java executable.
pub async fn download_jdk(
    asset: &RemoteJdk,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, JavaDownloadError> {
    tracing::info!(
        "Downloading Java build {} ({} bytes) from {}",
        asset.id,
        asset.size.map_or_else(|| "?".into(), |s| s.to_string()),
        asset.url
    );
    download_archive(asset, progress).await?;
    let asset = asset.clone();
    tokio::task::spawn_blocking(move || {
        verify_archive(&asset)?;
        extract_jdk(&asset.path, current_platform())
    })
    .await
    .map_err(|e| JavaDownloadError::Extract(e.to_string()))?
}

/// Finds the latest JDK `major` and installs it into the runtime directory.
pub async fn install_jdk(
    major: u32,
    data_dir: &Path,
    distribution: Option<JdkDistribution>,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, JavaDownloadError> {
    let asset = latest_open_jdk(major, data_dir, distribution)
        .await
        .ok_or(JavaDownloadError::NotFound(major))?;
    download_jdk(&asset, progress).await
}

/// Download progress in whole percent, as the launch bar shows it.
pub fn percent(received: u64, total: Option<u64>) -> u32 {
    match total {
        Some(t) if t > 0 => ((received as f64 / t as f64) * 100.0) as u32,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADOPTIUM: &str = r#"[
      {"version":{"major":17},"binary":{"os":"windows","image_type":"jdk","architecture":"x64",
        "package":{"link":"https://x/win.zip","size":1,"name":"win.zip","checksum":"AA"}}},
      {"version":{"major":17},"binary":{"os":"linux","image_type":"jre","architecture":"x64",
        "package":{"link":"https://x/jre.tar.gz","size":2,"name":"jre.tar.gz","checksum":"bb"}}},
      {"version":{"major":17},"binary":{"os":"linux","image_type":"jdk","architecture":"x64","extra":1,
        "package":{"link":"https://x/OpenJDK17U-jdk_x64_linux_hotspot_17.0.9_9.tar.gz","size":3,
        "name":"OpenJDK17U-jdk_x64_linux_hotspot_17.0.9_9.tar.gz","checksum":"cc"}}}
    ]"#;

    #[test]
    fn selects_the_matching_adoptium_asset() {
        let jdk =
            select_adoptium(ADOPTIUM, 17, "linux", "x64", Path::new("/d/runtime/x64")).unwrap();
        assert_eq!(jdk.id, "OpenJDK17U-jdk_x64_linux_hotspot_17.0.9_9.tar.gz");
        assert_eq!(jdk.size, Some(3));
        assert_eq!(jdk.algo, HashAlgo::Sha256);
        assert_eq!(jdk.path, Path::new("/d/runtime/x64").join(&jdk.id));
        let win = select_adoptium(ADOPTIUM, 17, "win32", "x64", Path::new("/r")).unwrap();
        assert_eq!(win.hash, "aa");
        assert!(select_adoptium(ADOPTIUM, 17, "darwin", "aarch64", Path::new("/r")).is_none());
        assert!(select_adoptium(ADOPTIUM, 21, "linux", "x64", Path::new("/r")).is_none());
        assert!(select_adoptium("[]", 17, "linux", "x64", Path::new("/r")).is_none());
    }

    #[test]
    fn builds_corretto_urls_per_platform() {
        let (url, md5) = corretto_urls(17, "linux", "x64");
        assert_eq!(
            url,
            "https://corretto.aws/downloads/latest/amazon-corretto-17-x64-linux-jdk.tar.gz"
        );
        assert_eq!(
            md5,
            "https://corretto.aws/downloads/latest_checksum/amazon-corretto-17-x64-linux-jdk.tar.gz"
        );
        assert_eq!(
            corretto_urls(21, "win32", "x64").0,
            "https://corretto.aws/downloads/latest/amazon-corretto-21-x64-windows-jdk.zip"
        );
        assert_eq!(
            corretto_urls(17, "darwin", "aarch64").0,
            "https://corretto.aws/downloads/latest/amazon-corretto-17-aarch64-macos-jdk.tar.gz"
        );
        assert_eq!(vendor_arch("arm64"), "aarch64");
        assert_eq!(vendor_arch("ia32"), "x64");
    }

    fn make_tar_gz(path: &Path) {
        let gz =
            flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let data = b"#!/bin/sh\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, "jdk-17.0.9+9/bin/java", &data[..])
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn extracts_tar_gz_and_checks_the_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("jdk.tar.gz");
        make_tar_gz(&archive);
        let mut asset = RemoteJdk {
            url: String::new(),
            size: None,
            id: "jdk.tar.gz".into(),
            hash: "00".into(),
            algo: HashAlgo::Sha256,
            path: archive.clone(),
        };
        assert!(matches!(
            verify_archive(&asset),
            Err(JavaDownloadError::Corrupted { .. })
        ));
        asset.hash = file_hash(&archive, HashAlgo::Sha256)
            .unwrap()
            .to_uppercase();
        verify_archive(&asset).unwrap();
        assert_eq!(file_hash(&archive, HashAlgo::Md5).unwrap().len(), 32);

        let exec = extract_jdk(&archive, "linux").unwrap();
        assert_eq!(exec, tmp.path().join("jdk-17.0.9+9/bin/java"));
        assert!(exec.exists());
        assert!(!archive.exists());
    }

    #[test]
    fn extracts_zip_using_the_first_entry_as_root() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("jdk.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip.add_directory("jdk-17.0.9+9/", opts).unwrap();
        zip.start_file("jdk-17.0.9+9/bin/javaw.exe", opts).unwrap();
        zip.write_all(b"exe").unwrap();
        zip.finish().unwrap();

        let exec = extract_jdk(&archive, "win32").unwrap();
        assert_eq!(
            exec,
            tmp.path()
                .join("jdk-17.0.9+9")
                .join("bin")
                .join("javaw.exe")
        );
        assert!(exec.exists());
        assert!(!archive.exists());
    }

    #[test]
    fn broken_zip_is_an_error_and_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("jdk.zip");
        std::fs::write(&archive, b"not a zip").unwrap();
        assert!(matches!(
            extract_jdk(&archive, "win32"),
            Err(JavaDownloadError::Extract(_))
        ));
        assert!(archive.exists());
    }

    #[test]
    fn percent_truncates() {
        assert_eq!(percent(50, Some(200)), 25);
        assert_eq!(percent(199, Some(200)), 99);
        assert_eq!(percent(1, None), 0);
    }
}
