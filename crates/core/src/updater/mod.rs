//! Self update from GitHub releases.
//!
//! Flow: [`check`] queries the releases API, picks the newest acceptable
//! release, downloads and verifies its signed manifest and returns an
//! [`Update`] for the current platform. [`download`] fetches the installer
//! with progress and checks its sha256. [`install`] runs it silently, after
//! which the caller quits the app.
//!
//! # Signed manifest
//!
//! Every release carries two extra assets next to the installers:
//!
//! - `manifest.json`: UTF-8 JSON, see [`Manifest`].
//! - `manifest.json.minisig`: minisign signature of the exact bytes of
//!   `manifest.json` (any minisign flavour, legacy or prehashed).
//!
//! ```json
//! {
//!   "version": "1.2.3",
//!   "assets": {
//!     "CraftGame-Launcher-Setup-1.2.3.exe": { "sha256": "<64 hex>", "size": 12345678 },
//!     "cgn.minecraft-launcher_1.2.3_amd64.deb": { "sha256": "<64 hex>", "size": 9876543 }
//!   }
//! }
//! ```
//!
//! `assets` is keyed by the release asset file name; `size` is optional.
//! The public key is compiled in ([`PUBLIC_KEY`]). The manifest `version`
//! must equal the release tag (without a leading `v`), which stops a signed
//! old manifest from being replayed on a newer tag. The installer is trusted
//! only through the sha256 in the verified manifest.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use nodejs_semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::http;

/// GitHub repository the releases come from.
pub const REPOSITORY: &str = "craftgame-net/minecraft-launcher";
const MANIFEST_NAME: &str = "manifest.json";
const SIGNATURE_NAME: &str = "manifest.json.minisig";
const MAX_MANIFEST_BYTES: usize = 1 << 20;

/// Minisign public key (the base64 line of the `.pub` file) that signs
/// release manifests. The matching secret key signs releases in CI
/// (`MINISIGN_KEY` secret); a manifest signed by anything else fails closed
/// with [`UpdateError::BadSignature`].
pub const PUBLIC_KEY: &str = "U0z4+h1tLme2ws7gbf6c8dWkPjfoC8B1azUoBE+2V91zr4J62bAyX4Xt";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("invalid version {0:?}")]
    BadVersion(String),
    #[error("release {0} has no signed manifest")]
    NoManifest(String),
    #[error("manifest signature is invalid: {0}")]
    BadSignature(String),
    #[error("invalid manifest: {0}")]
    BadManifest(String),
    #[error("manifest has no entry for {0}")]
    NotInManifest(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("download failed: {0}")]
    Download(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("automatic update is not supported on this platform")]
    Unsupported,
}

pub type Result<T> = std::result::Result<T, UpdateError>;

/// Platform the updater picks an installer for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }

    fn extension(self) -> Option<&'static str> {
        match self {
            Platform::Windows => Some(".exe"),
            Platform::Linux => Some(".deb"),
            Platform::MacOs => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// A GitHub release as returned by the releases API (used fields only).
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// Signed manifest content, see the module docs.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub assets: std::collections::BTreeMap<String, ManifestAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestAsset {
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// An available update, ready to download.
#[derive(Debug, Clone)]
pub struct Update {
    pub version: String,
    pub prerelease: bool,
    pub notes: String,
    pub asset_name: String,
    pub url: String,
    pub sha256: String,
    pub size: Option<u64>,
}

/// Parses a version, accepting a leading `v`.
pub fn parse_version(text: &str) -> Result<Version> {
    let t = text.trim();
    let t = t.strip_prefix('v').unwrap_or(t);
    Version::parse(t).map_err(|_| UpdateError::BadVersion(text.to_owned()))
}

/// True when `candidate` is strictly newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> Result<bool> {
    Ok(parse_version(candidate)? > parse_version(current)?)
}

/// Newest release newer than `current`, skipping drafts, unparsable tags and
/// (unless `allow_prerelease`) prereleases.
pub fn select_release<'a>(
    releases: &'a [Release],
    current: &str,
    allow_prerelease: bool,
) -> Result<Option<&'a Release>> {
    let current = parse_version(current)?;
    let mut best: Option<(Version, &Release)> = None;
    for r in releases {
        if r.draft || (r.prerelease && !allow_prerelease) {
            continue;
        }
        let Ok(v) = parse_version(&r.tag_name) else {
            continue;
        };
        if v <= current {
            continue;
        }
        if best.as_ref().is_none_or(|(b, _)| v > *b) {
            best = Some((v, r));
        }
    }
    Ok(best.map(|(_, r)| r))
}

/// Installer asset of a release for `platform`, if auto update is supported.
pub fn select_asset(release: &Release, platform: Platform) -> Option<&ReleaseAsset> {
    let ext = platform.extension()?;
    release.assets.iter().find(|a| {
        let n = a.name.to_ascii_lowercase();
        n.ends_with(ext) && !n.contains("blockmap")
    })
}

/// Verifies the minisign `signature` (file text) of `data` against `public_key`.
pub fn verify_signature(public_key: &str, signature: &str, data: &[u8]) -> Result<()> {
    let bad = |e: minisign_verify::Error| UpdateError::BadSignature(e.to_string());
    let key = minisign_verify::PublicKey::from_base64(public_key.trim())
        .or_else(|_| minisign_verify::PublicKey::decode(public_key))
        .map_err(bad)?;
    let sig = minisign_verify::Signature::decode(signature).map_err(bad)?;
    key.verify(data, &sig, true)
        .or_else(|_| key.verify(data, &sig, false))
        .map_err(bad)
}

/// Verifies and parses a manifest; also checks that it is for `tag`.
pub fn parse_manifest(
    public_key: &str,
    json: &[u8],
    signature: &str,
    tag: &str,
) -> Result<Manifest> {
    verify_signature(public_key, signature, json)?;
    let manifest: Manifest =
        serde_json::from_slice(json).map_err(|e| UpdateError::BadManifest(e.to_string()))?;
    if parse_version(&manifest.version)? != parse_version(tag)? {
        return Err(UpdateError::BadManifest(format!(
            "manifest version {} does not match release {tag}",
            manifest.version
        )));
    }
    Ok(manifest)
}

/// Builds the [`Update`] for one release from its verified manifest.
pub fn build_update(
    release: &Release,
    manifest: &Manifest,
    platform: Platform,
) -> Result<Option<Update>> {
    let Some(asset) = select_asset(release, platform) else {
        return Ok(None);
    };
    let entry = manifest
        .assets
        .get(&asset.name)
        .ok_or_else(|| UpdateError::NotInManifest(asset.name.clone()))?;
    Ok(Some(Update {
        version: parse_version(&release.tag_name)?.to_string(),
        prerelease: release.prerelease,
        notes: release.body.clone().unwrap_or_default(),
        asset_name: asset.name.clone(),
        url: asset.browser_download_url.clone(),
        sha256: entry.sha256.to_ascii_lowercase(),
        size: entry.size.or((asset.size > 0).then_some(asset.size)),
    }))
}

/// Checks `sha256_hex` (case-insensitive) against `data`'s digest.
pub fn check_sha256(data: &[u8], expected: &str) -> Result<()> {
    let actual = hex::encode(Sha256::digest(data));
    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err(UpdateError::HashMismatch {
            expected: expected.to_owned(),
            actual,
        })
    }
}

async fn fetch_bytes(url: &str, limit: usize) -> Result<Vec<u8>> {
    let resp = http::client()
        .get(url)
        .send()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdateError::Download(format!(
            "HTTP {} from {url}",
            resp.status()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;
    if bytes.len() > limit {
        return Err(UpdateError::Download(format!("{url} is too large")));
    }
    Ok(bytes.to_vec())
}

/// Queries GitHub and returns the update for this platform, if any.
///
/// `current` is normally [`crate::VERSION`]. Returns `Ok(None)` when up to
/// date or when the platform has no auto update (macOS).
pub async fn check(current: &str, allow_prerelease: bool) -> Result<Option<Update>> {
    let platform = Platform::current();
    if platform.extension().is_none() {
        return Ok(None);
    }
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases?per_page=30");
    let releases: Vec<Release> = http::client()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?
        .error_for_status()
        .map_err(|e| UpdateError::Download(e.to_string()))?
        .json()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;
    let Some(release) = select_release(&releases, current, allow_prerelease)? else {
        return Ok(None);
    };
    let find = |name: &str| release.assets.iter().find(|a| a.name == name);
    let (Some(m), Some(s)) = (find(MANIFEST_NAME), find(SIGNATURE_NAME)) else {
        return Err(UpdateError::NoManifest(release.tag_name.clone()));
    };
    let json = fetch_bytes(&m.browser_download_url, MAX_MANIFEST_BYTES).await?;
    let sig = fetch_bytes(&s.browser_download_url, MAX_MANIFEST_BYTES).await?;
    let sig = String::from_utf8_lossy(&sig);
    let manifest = parse_manifest(PUBLIC_KEY, &json, &sig, &release.tag_name)?;
    build_update(release, &manifest, platform)
}

/// Downloads the installer into `dir`, reporting `(downloaded, total)` bytes,
/// and verifies its sha256. A file that fails verification is removed.
pub async fn download(
    update: &Update,
    dir: &Path,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf> {
    // The asset name comes from the network: keep only the file name part.
    let name = Path::new(&update.asset_name)
        .file_name()
        .ok_or_else(|| UpdateError::BadManifest("empty asset name".into()))?;
    tokio::fs::create_dir_all(dir).await?;
    let path = dir.join(name);
    let resp = http::client()
        .get(&update.url)
        .timeout(std::time::Duration::from_secs(3600))
        .send()
        .await
        .map_err(|e| UpdateError::Download(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdateError::Download(format!(
            "HTTP {} from {}",
            resp.status(),
            update.url
        )));
    }
    let total = resp.content_length().or(update.size);
    let mut file = tokio::fs::File::create(&path).await?;
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| UpdateError::Download(e.to_string()))?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        progress(done, total);
    }
    file.flush().await?;
    drop(file);
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(&update.sha256) {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(UpdateError::HashMismatch {
            expected: update.sha256.clone(),
            actual,
        });
    }
    Ok(path)
}

/// Command line that installs `installer` silently on `platform`.
pub fn install_command(platform: Platform, installer: &Path) -> Option<(String, Vec<String>)> {
    let p = installer.to_string_lossy().into_owned();
    match platform {
        Platform::Windows => Some((p, vec!["/S".into(), "--updated".into()])),
        Platform::Linux => Some(("pkexec".into(), vec!["dpkg".into(), "-i".into(), p])),
        Platform::MacOs => None,
    }
}

/// Starts the silent installer and returns without waiting for it. The
/// caller must quit the app right after, so the installer can replace it.
pub fn install(installer: &Path) -> Result<()> {
    let (program, args) =
        install_command(Platform::current(), installer).ok_or(UpdateError::Unsupported)?;
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn release(tag: &str, pre: bool, assets: &[&str]) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: pre,
            body: None,
            assets: assets
                .iter()
                .map(|n| ReleaseAsset {
                    name: (*n).into(),
                    browser_download_url: format!("https://x/{n}"),
                    size: 1,
                })
                .collect(),
        }
    }

    fn keypair() -> (String, minisign::SecretKey) {
        let kp = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        (kp.pk.to_box().unwrap().to_string(), kp.sk)
    }

    fn sign(sk: &minisign::SecretKey, pk: &str, data: &[u8]) -> String {
        let pk = minisign::PublicKeyBox::from_string(pk)
            .unwrap()
            .into_public_key()
            .unwrap();
        minisign::sign(Some(&pk), sk, Cursor::new(data), None, None)
            .unwrap()
            .to_string()
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("v0.16.0", "0.15.12").unwrap());
        assert!(!is_newer("0.15.12", "0.15.12").unwrap());
        assert!(is_newer("0.16.0", "0.16.0-beta.1").unwrap());
        assert!(!is_newer("0.16.0-beta.1", "0.16.0").unwrap());
        assert!(is_newer("0.10.0", "0.9.9").unwrap());
        assert!(is_newer("nope", "0.1.0").is_err());
    }

    #[test]
    fn release_selection() {
        let mut draft = release("v9.0.0", false, &[]);
        draft.draft = true;
        let rs = vec![
            draft,
            release("v0.15.0", false, &[]),
            release("v0.16.0", false, &[]),
            release("v0.17.0-beta.1", true, &[]),
            release("garbage", false, &[]),
        ];
        assert_eq!(
            select_release(&rs, "0.15.12", false)
                .unwrap()
                .unwrap()
                .tag_name,
            "v0.16.0"
        );
        assert_eq!(
            select_release(&rs, "0.15.12", true)
                .unwrap()
                .unwrap()
                .tag_name,
            "v0.17.0-beta.1"
        );
        assert!(select_release(&rs, "0.16.0", false).unwrap().is_none());
    }

    #[test]
    fn asset_selection() {
        let r = release(
            "v1.0.0",
            false,
            &[
                "a.exe.blockmap",
                "Setup.exe",
                "x.deb",
                "x.dmg",
                "manifest.json",
            ],
        );
        assert_eq!(
            select_asset(&r, Platform::Windows).unwrap().name,
            "Setup.exe"
        );
        assert_eq!(select_asset(&r, Platform::Linux).unwrap().name, "x.deb");
        assert!(select_asset(&r, Platform::MacOs).is_none());
    }

    #[test]
    fn manifest_flow() {
        let (pk, sk) = keypair();
        let installer = b"installer bytes";
        let json = format!(
            r#"{{"version":"1.2.3","assets":{{"Setup.exe":{{"sha256":"{}","size":15}}}}}}"#,
            hex::encode(Sha256::digest(installer))
        );
        let sig = sign(&sk, &pk, json.as_bytes());
        let key_line = pk.lines().nth(1).unwrap();
        let m = parse_manifest(key_line, json.as_bytes(), &sig, "v1.2.3").unwrap();

        let r = release("v1.2.3", false, &["Setup.exe"]);
        let u = build_update(&r, &m, Platform::Windows).unwrap().unwrap();
        assert_eq!(u.version, "1.2.3");
        assert_eq!(u.size, Some(15));
        check_sha256(installer, &u.sha256).unwrap();
        assert!(matches!(
            check_sha256(b"other", &u.sha256),
            Err(UpdateError::HashMismatch { .. })
        ));
        assert!(build_update(&r, &m, Platform::MacOs).unwrap().is_none());

        let r2 = release("v1.2.3", false, &["Other.exe"]);
        assert!(matches!(
            build_update(&r2, &m, Platform::Windows),
            Err(UpdateError::NotInManifest(_))
        ));
    }

    #[test]
    fn signature_failures() {
        let (pk, sk) = keypair();
        let (other_pk, _) = keypair();
        let json = br#"{"version":"1.2.3","assets":{}}"#;
        let sig = sign(&sk, &pk, json);
        let key_line = pk.lines().nth(1).unwrap();
        let other_line = other_pk.lines().nth(1).unwrap();
        assert!(matches!(
            parse_manifest(other_line, json, &sig, "1.2.3"),
            Err(UpdateError::BadSignature(_))
        ));
        assert!(matches!(
            parse_manifest(
                key_line,
                br#"{"version":"1.2.3","assets":{"a":1}}"#,
                &sig,
                "1.2.3"
            ),
            Err(UpdateError::BadSignature(_))
        ));
        // Replay of an old signed manifest under a newer tag.
        assert!(matches!(
            parse_manifest(key_line, json, &sig, "1.2.4"),
            Err(UpdateError::BadManifest(_))
        ));
        assert!(matches!(
            parse_manifest(PUBLIC_KEY, json, &sig, "1.2.3"),
            Err(UpdateError::BadSignature(_))
        ));
    }

    #[test]
    fn install_commands() {
        let (p, a) = install_command(Platform::Windows, Path::new("C:/s.exe")).unwrap();
        assert_eq!(p, "C:/s.exe");
        assert_eq!(a, ["/S", "--updated"]);
        let (p, a) = install_command(Platform::Linux, Path::new("/t/x.deb")).unwrap();
        assert_eq!(p, "pkexec");
        assert_eq!(a, ["dpkg", "-i", "/t/x.deb"]);
        assert!(install_command(Platform::MacOs, Path::new("x.dmg")).is_none());
    }
}
