//! Mojang index processor.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Asset, HashAlgo, SyncError, hash_bytes, hash_matches, validate_local_file};
use crate::distribution::join_within;
use crate::distribution::platform::{current_arch, mojang_os};

pub const VERSION_MANIFEST_ENDPOINT: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const ASSET_RESOURCE_ENDPOINT: &str = "https://resources.download.minecraft.net";
/// Unused.
pub const LAUNCHER_JSON_ENDPOINT: &str = "https://launchermeta.mojang.com/mc/launcher.json";

/// Remote endpoints; tests point them at a local server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MojangEndpoints {
    pub version_manifest: String,
    pub resources: String,
}

impl Default for MojangEndpoints {
    fn default() -> Self {
        Self {
            version_manifest: VERSION_MANIFEST_ENDPOINT.to_owned(),
            resources: ASSET_RESOURCE_ENDPOINT.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RuleOs {
    #[serde(default)]
    pub name: Option<String>,
}

/// One entry of a library's `rules`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryRule {
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub os: Option<RuleOs>,
}

/// `validateLibraryRules`: `None` → false; the first rule with both
/// `action` and `os` decides; no deciding rule → true.
pub fn validate_library_rules(rules: Option<&[LibraryRule]>, mojang_os: &str) -> bool {
    let Some(rules) = rules else { return false };
    for rule in rules {
        let (Some(action), Some(os)) = (rule.action.as_deref().filter(|a| !a.is_empty()), &rule.os)
        else {
            continue;
        };
        let matches = os.name.as_deref() == Some(mojang_os);
        match action {
            "allow" => return matches,
            "disallow" => return !matches,
            _ => {}
        }
    }
    true
}

/// `validateLibraryNatives`: true if `None`, else has the OS key.
pub fn validate_library_natives(natives: Option<&Map<String, Value>>, mojang_os: &str) -> bool {
    natives.is_none_or(|n| n.contains_key(mojang_os))
}

/// `isLibraryCompatible`.
pub fn is_library_compatible(
    rules: Option<&[LibraryRule]>,
    natives: Option<&Map<String, Value>>,
    mojang_os: &str,
) -> bool {
    match rules {
        None => validate_library_natives(natives, mojang_os),
        Some(rules) => validate_library_rules(Some(rules), mojang_os),
    }
}

/// `process.arch` with its first `x` removed: `x64`→`64`, `arm64`→`arm64`.
pub fn natives_arch(arch: &str) -> String {
    arch.replacen('x', "", 1)
}

#[derive(Debug, Clone, Deserialize)]
struct DownloadInfo {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct LibraryDownloads {
    #[serde(default)]
    artifact: Option<DownloadInfo>,
    #[serde(default)]
    classifiers: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Deserialize)]
struct Library {
    #[serde(default)]
    name: String,
    #[serde(default)]
    rules: Option<Vec<LibraryRule>>,
    #[serde(default)]
    natives: Option<Map<String, Value>>,
    #[serde(default)]
    downloads: Option<LibraryDownloads>,
}

#[derive(Debug, Clone, Deserialize)]
struct AssetIndexRef {
    id: String,
    #[serde(default)]
    sha1: Option<String>,
    url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ClientDownloads {
    client: DownloadInfo,
}

#[derive(Debug, Clone, Deserialize)]
struct LoggingFile {
    id: String,
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct LoggingClient {
    file: LoggingFile,
}

#[derive(Debug, Clone, Deserialize)]
struct Logging {
    client: Option<LoggingClient>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionJson {
    id: String,
    asset_index: AssetIndexRef,
    #[serde(default)]
    libraries: Vec<Library>,
    downloads: ClientDownloads,
    #[serde(default)]
    logging: Option<Logging>,
}

#[derive(Debug, Clone, Deserialize)]
struct AssetObject {
    hash: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct AssetIndex {
    #[serde(default)]
    objects: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct ManifestEntry {
    id: String,
    url: String,
    #[serde(default)]
    sha1: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct VersionManifest {
    versions: Vec<ManifestEntry>,
}

/// Invalid files found by [`MojangIndexProcessor::validate`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MojangAssets {
    pub assets: Vec<Asset>,
    pub libraries: Vec<Asset>,
    pub client: Vec<Asset>,
    pub misc: Vec<Asset>,
}

/// `loadContentWithRemoteFallback`: the local file if it matches `sha1`
/// (or no hash is given), else a fresh download written to `path`.
///
/// A local file that matches but does not parse is an error, without a
/// network fallback. Network or write errors are logged and give `None`.
///
/// The raw response bytes are written instead of re-serialized JSON,
/// so the file keeps Mojang's hash; a mismatch after download is logged.
pub async fn load_content_with_remote_fallback(
    url: &str,
    path: &Path,
    sha1: Option<&str>,
) -> Result<Option<Value>, SyncError> {
    if let Ok(bytes) = tokio::fs::read(path).await
        && sha1.is_none_or(|h| hash_matches(&hash_bytes(&bytes, HashAlgo::Sha1), h))
    {
        return serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| SyncError::LoadFailure {
                path: path.display().to_string(),
                message: e.to_string(),
            });
    }
    match fetch_and_store(url, path).await {
        Ok((value, bytes)) => {
            if let Some(h) = sha1
                && !hash_matches(&hash_bytes(&bytes, HashAlgo::Sha1), h)
            {
                tracing::warn!("Downloaded {url} does not match its SHA-1 {h}.");
            }
            Ok(Some(value))
        }
        Err(e) => {
            tracing::error!("Error during {url} request: {e}");
            Ok(None)
        }
    }
}

async fn fetch_and_store(url: &str, path: &Path) -> Result<(Value, Vec<u8>), SyncError> {
    let text = crate::http::get_text(url).await?;
    let value: Value = crate::http::parse_json(&text, url)?;
    let bytes = text.into_bytes();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| SyncError::io(format!("Failed to create {}", parent.display()), e))?;
    }
    let tmp = path.with_extension("json.tmp");
    tokio::fs::write(&tmp, &bytes)
        .await
        .map_err(|e| SyncError::io(format!("Failed to write {}", tmp.display()), e))?;
    tokio::fs::rename(&tmp, path)
        .await
        .map_err(|e| SyncError::io(format!("Failed to write {}", path.display()), e))?;
    Ok((value, bytes))
}

fn version_json_path(common_dir: &Path, version: &str) -> Result<PathBuf, SyncError> {
    join_within(
        &common_dir.join("versions"),
        &format!("{version}/{version}.json"),
    )
    .ok_or_else(|| SyncError::UnsafePath(version.to_owned()))
}

/// Validates the Mojang files of one Minecraft version.
#[derive(Debug, Clone)]
pub struct MojangIndexProcessor {
    common_dir: PathBuf,
    version: String,
    endpoints: MojangEndpoints,
    version_json: Option<Value>,
    asset_index: Option<Value>,
}

impl MojangIndexProcessor {
    pub fn new(common_dir: PathBuf, version: String) -> Self {
        Self::with_endpoints(common_dir, version, MojangEndpoints::default())
    }

    pub fn with_endpoints(
        common_dir: PathBuf,
        version: String,
        endpoints: MojangEndpoints,
    ) -> Self {
        Self {
            common_dir,
            version,
            endpoints,
            version_json: None,
            asset_index: None,
        }
    }

    pub fn total_stages(&self) -> usize {
        4
    }

    fn assets_dir(&self) -> PathBuf {
        self.common_dir.join("assets")
    }

    /// Fetches the manifest, the version JSON and the asset index.
    pub async fn init(&mut self) -> Result<(), SyncError> {
        let version_json = self.get_version_json().await?;
        let parsed = parse_version_json(&version_json)?;
        let index_path = join_within(
            &self.assets_dir().join("indexes"),
            &format!("{}.json", parsed.asset_index.id),
        )
        .ok_or_else(|| SyncError::UnsafePath(parsed.asset_index.id.clone()))?;
        let asset_index = load_content_with_remote_fallback(
            &parsed.asset_index.url,
            &index_path,
            parsed.asset_index.sha1.as_deref(),
        )
        .await?
        .ok_or_else(|| SyncError::AssetIndexDownload(parsed.asset_index.id.clone()))?;
        self.version_json = Some(version_json);
        self.asset_index = Some(asset_index);
        Ok(())
    }

    /// The version JSON loaded by [`Self::init`].
    pub fn version_json(&self) -> Option<&Value> {
        self.version_json.as_ref()
    }

    /// Manifest, then the version JSON (`getVersionJson`). Launch calls it
    /// after the sync.
    pub async fn get_version_json(&self) -> Result<Value, SyncError> {
        let path = version_json_path(&self.common_dir, &self.version)?;
        match self.load_version_manifest().await {
            Some(manifest) => {
                let entry = manifest
                    .versions
                    .iter()
                    .find(|v| v.id == self.version)
                    .ok_or_else(|| SyncError::InvalidVersion(self.version.clone()))?;
                load_content_with_remote_fallback(&entry.url, &path, entry.sha1.as_deref())
                    .await?
                    .ok_or_else(|| SyncError::VersionJsonDownload(self.version.clone()))
            }
            None => {
                // Offline: the local file is used without a hash check.
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|_| SyncError::VersionJsonMissing(self.version.clone()))?;
                serde_json::from_slice(&bytes).map_err(|e| SyncError::LoadFailure {
                    path: path.display().to_string(),
                    message: e.to_string(),
                })
            }
        }
    }

    async fn load_version_manifest(&self) -> Option<VersionManifest> {
        match crate::http::get_json(&self.endpoints.version_manifest).await {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::error!("Error during version manifest request: {e}");
                None
            }
        }
    }

    /// Checks assets, libraries, client jar and log config, calling
    /// `on_stage_complete` after each of the 4 stages. Needs [`Self::init`].
    pub async fn validate(
        &self,
        mut on_stage_complete: impl FnMut(),
    ) -> Result<MojangAssets, SyncError> {
        let version_json = self
            .version_json
            .as_ref()
            .ok_or_else(|| SyncError::Other("Mojang index processor is not initialized.".into()))?;
        let parsed = parse_version_json(version_json)?;
        let asset_index: AssetIndex =
            serde_json::from_value(self.asset_index.clone().unwrap_or_default())
                .map_err(|e| SyncError::Other(format!("Malformed asset index: {e}")))?;

        let assets = self.validate_assets(&asset_index).await;
        on_stage_complete();
        let libraries = self.validate_libraries(&parsed).await;
        on_stage_complete();
        let client = self.validate_client(&parsed).await?;
        on_stage_complete();
        let misc = self.validate_log_config(&parsed).await?;
        on_stage_complete();
        Ok(MojangAssets {
            assets,
            libraries,
            client,
            misc,
        })
    }

    /// An asset hash that is not hex (it builds the path) is skipped
    /// with a warning instead of writing outside the objects dir.
    async fn validate_assets(&self, index: &AssetIndex) -> Vec<Asset> {
        let objects = self.assets_dir().join("objects");
        let mut out = Vec::new();
        for (name, obj) in &index.objects {
            let Ok(obj) = serde_json::from_value::<AssetObject>(obj.clone()) else {
                tracing::warn!("Skipping malformed asset {name}.");
                continue;
            };
            if obj.hash.len() < 2 || !obj.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                tracing::warn!("Skipping asset {name} with invalid hash {}.", obj.hash);
                continue;
            }
            let prefix = &obj.hash[..2];
            let path = objects.join(prefix).join(&obj.hash);
            if !validate_local_file(&path, HashAlgo::Sha1, Some(&obj.hash)).await {
                out.push(Asset {
                    id: name.clone(),
                    url: format!("{}/{prefix}/{}", self.endpoints.resources, obj.hash),
                    hash: Some(obj.hash),
                    algo: HashAlgo::Sha1,
                    size: obj.size,
                    path,
                });
            }
        }
        out
    }

    /// A compatible library without the artifact or classifier entry
    /// for this OS is skipped with a warning.
    async fn validate_libraries(&self, version: &VersionJson) -> Vec<Asset> {
        let os = mojang_os();
        let arch = natives_arch(current_arch());
        let lib_dir = self.common_dir.join("libraries");
        let mut out = Vec::new();
        for lib in &version.libraries {
            if !is_library_compatible(lib.rules.as_deref(), lib.natives.as_ref(), os) {
                continue;
            }
            let downloads = lib.downloads.clone().unwrap_or_default();
            let artifact = match &lib.natives {
                None => downloads.artifact,
                Some(natives) => natives
                    .get(os)
                    .and_then(Value::as_str)
                    .map(|c| c.replacen("${arch}", &arch, 1))
                    .and_then(|c| downloads.classifiers.as_ref()?.get(&c).cloned())
                    .and_then(|v| serde_json::from_value::<DownloadInfo>(v).ok()),
            };
            let Some(artifact) = artifact else {
                tracing::warn!("Library {} has no download for {os}, skipping.", lib.name);
                continue;
            };
            let Some(path) = artifact
                .path
                .as_deref()
                .and_then(|p| join_within(&lib_dir, p))
            else {
                tracing::warn!("Library {} has no valid path, skipping.", lib.name);
                continue;
            };
            if !validate_local_file(&path, HashAlgo::Sha1, artifact.sha1.as_deref()).await {
                out.push(Asset {
                    id: lib.name.clone(),
                    hash: artifact.sha1,
                    algo: HashAlgo::Sha1,
                    size: artifact.size,
                    url: artifact.url,
                    path,
                });
            }
        }
        out
    }

    async fn validate_client(&self, version: &VersionJson) -> Result<Vec<Asset>, SyncError> {
        let id = &version.id;
        let path = join_within(&self.common_dir.join("versions"), &format!("{id}/{id}.jar"))
            .ok_or_else(|| SyncError::UnsafePath(id.clone()))?;
        let client = &version.downloads.client;
        if validate_local_file(&path, HashAlgo::Sha1, client.sha1.as_deref()).await {
            return Ok(Vec::new());
        }
        Ok(vec![Asset {
            id: format!("{id} client"),
            hash: client.sha1.clone(),
            algo: HashAlgo::Sha1,
            size: client.size,
            url: client.url.clone(),
            path,
        }])
    }

    /// A version without `logging` has no log config.
    async fn validate_log_config(&self, version: &VersionJson) -> Result<Vec<Asset>, SyncError> {
        let Some(file) = version
            .logging
            .as_ref()
            .and_then(|l| l.client.as_ref())
            .map(|c| &c.file)
        else {
            return Ok(Vec::new());
        };
        let path = join_within(&self.assets_dir().join("log_configs"), &file.id)
            .ok_or_else(|| SyncError::UnsafePath(file.id.clone()))?;
        if validate_local_file(&path, HashAlgo::Sha1, file.sha1.as_deref()).await {
            return Ok(Vec::new());
        }
        Ok(vec![Asset {
            id: file.id.clone(),
            hash: file.sha1.clone(),
            algo: HashAlgo::Sha1,
            size: file.size,
            url: file.url.clone(),
            path,
        }])
    }
}

fn parse_version_json(value: &Value) -> Result<VersionJson, SyncError> {
    serde_json::from_value(value.clone())
        .map_err(|e| SyncError::Other(format!("Malformed version json: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distribution::test_server::{Reply, serve};
    use serde_json::json;

    fn rules(v: Value) -> Vec<LibraryRule> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn is_library_compatible_respects_rules_and_natives() {
        let os = mojang_os();
        assert!(is_library_compatible(None, None, os));
        let natives = json!({ os: "natives" });
        let natives = natives.as_object().unwrap();
        assert!(is_library_compatible(None, Some(natives), os));
        assert!(validate_library_natives(Some(natives), os));
        let allow = rules(json!([{"action": "allow", "os": {"name": os}}]));
        assert!(is_library_compatible(Some(&allow), None, os));
        let other = rules(json!([{"action": "allow", "os": {"name": "other-os"}}]));
        assert!(!is_library_compatible(Some(&other), None, os));
    }

    #[test]
    fn library_rules_edge_cases() {
        assert!(!validate_library_rules(None, "linux"));
        assert!(validate_library_rules(Some(&[]), "linux"));
        // Rules without os are skipped; the first deciding rule wins.
        let r = rules(
            json!([{"action": "allow"}, {"action": "disallow", "os": {"name": "osx"}},
                              {"action": "allow", "os": {"name": "linux"}}]),
        );
        assert!(validate_library_rules(Some(&r), "linux"));
        assert!(!validate_library_rules(Some(&r), "osx"));
        let unknown = rules(json!([{"action": "maybe", "os": {"name": "linux"}}]));
        assert!(validate_library_rules(Some(&unknown), "windows"));
        assert!(!validate_library_natives(
            Some(json!({"osx": "x"}).as_object().unwrap()),
            "linux"
        ));
        assert_eq!(natives_arch("x64"), "64");
        assert_eq!(natives_arch("arm64"), "arm64");
        assert_eq!(natives_arch("ia32"), "ia32");
    }

    fn sha1(s: &str) -> String {
        hash_bytes(s.as_bytes(), HashAlgo::Sha1)
    }

    #[tokio::test]
    async fn load_content_uses_cache_and_refetches_on_mismatch() {
        let body = r#"{"a":1}"#;
        let srv = serve(move |_, _| Reply::Ok(200, body.as_bytes().to_vec())).await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x/y.json");
        let url = format!("{}/y.json", srv.base);

        // Missing: downloaded and stored as raw bytes.
        let v = load_content_with_remote_fallback(&url, &path, Some(&sha1(body)))
            .await
            .unwrap();
        assert_eq!(v, Some(json!({"a": 1})));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert_eq!(srv.hits(), 1);

        // Cache hit.
        load_content_with_remote_fallback(&url, &path, Some(&sha1(body)))
            .await
            .unwrap();
        assert_eq!(srv.hits(), 1);

        // Hash mismatch: fetched again.
        std::fs::write(&path, r#"{"a": 2}"#).unwrap();
        let v = load_content_with_remote_fallback(&url, &path, Some(&sha1(body)))
            .await
            .unwrap();
        assert_eq!(v, Some(json!({"a": 1})));
        assert_eq!(srv.hits(), 2);

        // No hash: the local file wins; a malformed one is an error.
        std::fs::write(&path, r#"{"a": 3}"#).unwrap();
        let v = load_content_with_remote_fallback(&url, &path, None)
            .await
            .unwrap();
        assert_eq!(v, Some(json!({"a": 3})));
        std::fs::write(&path, "nope").unwrap();
        assert!(matches!(
            load_content_with_remote_fallback(&url, &path, None).await,
            Err(SyncError::LoadFailure { .. })
        ));
    }

    #[tokio::test]
    async fn load_content_network_error_gives_none() {
        let srv = serve(|_, _| Reply::Ok(404, Vec::new())).await;
        let tmp = tempfile::tempdir().unwrap();
        let v = load_content_with_remote_fallback(
            &format!("{}/x", srv.base),
            &tmp.path().join("x.json"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(v, None);
    }

    /// Writes a version JSON (read offline, since the manifest URL fails)
    /// and serves its asset index and files.
    async fn mojang_fixture(
        common: &Path,
    ) -> (
        MojangIndexProcessor,
        crate::distribution::test_server::TestServer,
    ) {
        let os = mojang_os();
        let arch = natives_arch(current_arch());
        let index = json!({"objects": {
            "a.png": {"hash": sha1("A"), "size": 1},
            "b.png": {"hash": sha1("B"), "size": 1},
            "evil": {"hash": "../../x", "size": 1}
        }})
        .to_string();
        let index_sha1 = sha1(&index);
        let srv = serve(move |path, _| match path {
            "/index.json" => Reply::Ok(200, index.clone().into_bytes()),
            _ => Reply::Ok(404, Vec::new()),
        })
        .await;
        let base = srv.base.clone();
        let version = json!({
            "id": "1.0",
            "assetIndex": {"id": "5", "sha1": index_sha1, "url": format!("{base}/index.json")},
            "downloads": {"client": {"sha1": sha1("CLIENT"), "size": 6, "url": format!("{base}/client.jar")}},
            "logging": {"client": {"file": {"id": "log.xml", "sha1": sha1("LOG"), "size": 3, "url": format!("{base}/log.xml")}}},
            "libraries": [
                {"name": "g:plain:1", "downloads": {"artifact": {"path": "g/plain.jar", "sha1": sha1("P"), "size": 1, "url": format!("{base}/plain.jar")}}},
                {"name": "g:other-os:1", "rules": [{"action": "allow", "os": {"name": "other-os"}}],
                 "downloads": {"artifact": {"path": "g/other.jar", "sha1": sha1("O"), "size": 1, "url": format!("{base}/other.jar")}}},
                {"name": "g:native:1", "natives": {os: "natives-${arch}"},
                 "downloads": {"classifiers": {format!("natives-{arch}"): {"path": "g/native.jar", "sha1": sha1("N"), "size": 1, "url": format!("{base}/native.jar")}}}},
                {"name": "g:broken:1", "rules": [], "natives": {"other-os": "x"}, "downloads": {}}
            ]
        });
        let vpath = common.join("versions/1.0/1.0.json");
        std::fs::create_dir_all(vpath.parent().unwrap()).unwrap();
        std::fs::write(&vpath, version.to_string()).unwrap();
        let processor = MojangIndexProcessor::with_endpoints(
            common.to_path_buf(),
            "1.0".into(),
            MojangEndpoints {
                version_manifest: format!("{base}/no-manifest"),
                resources: format!("{base}/res"),
            },
        );
        (processor, srv)
    }

    #[tokio::test]
    async fn validates_a_version_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let (mut p, _srv) = mojang_fixture(&common).await;
        p.init().await.unwrap();
        assert!(common.join("assets/indexes/5.json").exists());

        let mut stages = 0;
        let r = p.validate(|| stages += 1).await.unwrap();
        assert_eq!(stages, 4);
        let ids: Vec<&str> = r.assets.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a.png", "b.png"]);
        let a = &r.assets[0];
        let h = sha1("A");
        assert_eq!(a.path, common.join("assets/objects").join(&h[..2]).join(&h));
        assert!(a.url.ends_with(&format!("/res/{}/{h}", &h[..2])));

        let libs: Vec<&str> = r.libraries.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(libs, ["g:plain:1", "g:native:1"]);
        assert_eq!(r.libraries[1].path, common.join("libraries/g/native.jar"));
        assert_eq!(r.client[0].id, "1.0 client");
        assert_eq!(r.client[0].path, common.join("versions/1.0/1.0.jar"));
        assert_eq!(r.misc[0].path, common.join("assets/log_configs/log.xml"));

        // Valid files are not listed.
        std::fs::create_dir_all(common.join("libraries/g")).unwrap();
        std::fs::write(common.join("libraries/g/plain.jar"), "P").unwrap();
        std::fs::write(common.join("versions/1.0/1.0.jar"), "CLIENT").unwrap();
        let r = p.validate(|| {}).await.unwrap();
        assert_eq!(r.libraries.len(), 1);
        assert!(r.client.is_empty());
    }

    #[tokio::test]
    async fn missing_version_offline_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let srv = serve(|_, _| Reply::Ok(404, Vec::new())).await;
        let p = MojangIndexProcessor::with_endpoints(
            tmp.path().to_path_buf(),
            "9.9".into(),
            MojangEndpoints {
                version_manifest: format!("{}/m", srv.base),
                resources: String::new(),
            },
        );
        let err = p.get_version_json().await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "Unable to load version manifest and 9.9 json index does not exist locally."
        );
    }

    #[tokio::test]
    async fn version_from_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let version = r#"{"id":"2.0"}"#;
        let srv = serve(move |path, _| match path {
            "/m" => Reply::Ok(
                200,
                r#"{"versions":[{"id":"2.0","url":"PLACEHOLDER"}]}"#.into(),
            ),
            "/v" => Reply::Ok(200, version.into()),
            _ => Reply::Ok(404, Vec::new()),
        })
        .await;
        // The manifest has to name the server URL, so serve it from a second server.
        let v_url = format!("{}/v", srv.base);
        let manifest =
            json!({"versions": [{"id": "2.0", "url": v_url, "sha1": sha1(version)}]}).to_string();
        let msrv = serve(move |_, _| Reply::Ok(200, manifest.clone().into_bytes())).await;
        let mk = |v: &str| {
            MojangIndexProcessor::with_endpoints(
                tmp.path().to_path_buf(),
                v.into(),
                MojangEndpoints {
                    version_manifest: format!("{}/m", msrv.base),
                    resources: String::new(),
                },
            )
        };
        assert_eq!(
            mk("2.0").get_version_json().await.unwrap(),
            json!({"id": "2.0"})
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("versions/2.0/2.0.json")).unwrap(),
            version
        );
        assert_eq!(
            mk("3.0").get_version_json().await.unwrap_err().to_string(),
            "Invalid version: 3.0."
        );
    }
}
