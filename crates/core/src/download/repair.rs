//! Full repair: validate every file of a server, then download what is
//! missing.
//!
//! Runs as a task in the launcher process instead of a forked worker; the
//! events keep the order and meaning of the worker messages.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::{
    Asset, Downloader, MojangEndpoints, MojangIndexProcessor, SyncError, expected_download_size,
    post_download, validate_distribution,
};
use crate::distribution::Distribution;

/// Progress events, in the order the UI expects:
/// `ValidateProgress` ×5 (20, 40, 60, 80, 100), `ValidateComplete`, then,
/// only when files are invalid, `DownloadProgress`* and `DownloadComplete`.
/// Failures are the `Err` of the call; show [`SyncError::displayable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairEvent {
    ValidateProgress {
        percent: u8,
    },
    ValidateComplete {
        invalid_count: usize,
    },
    /// Sent when `percent` changes. `percent` is clamped to 0..=100 and is
    /// 100 when nothing has a declared size.
    DownloadProgress {
        percent: u8,
        downloaded: u64,
        total: u64,
    },
    DownloadComplete,
}

/// Validates and repairs the files of one server.
pub struct FullRepair {
    common_dir: PathBuf,
    distribution: Arc<Distribution>,
    server_id: String,
    endpoints: MojangEndpoints,
    downloader: Downloader,
    invalid: Vec<Asset>,
}

impl FullRepair {
    /// Uses the already loaded distribution.
    pub fn new(common_dir: PathBuf, distribution: Arc<Distribution>, server_id: String) -> Self {
        Self {
            common_dir,
            distribution,
            server_id,
            endpoints: MojangEndpoints::default(),
            downloader: Downloader::default(),
            invalid: Vec::new(),
        }
    }

    pub fn with_endpoints(mut self, endpoints: MojangEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    pub fn with_downloader(mut self, downloader: Downloader) -> Self {
        self.downloader = downloader;
        self
    }

    /// Files found invalid by the last [`Self::validate`].
    pub fn invalid_assets(&self) -> &[Asset] {
        &self.invalid
    }

    /// Fetches the Mojang indexes, checks all files and returns the number
    /// of files to download.
    ///
    /// Assets that share a path (asset names with the same hash,
    /// duplicate modules) are listed once, so they are not downloaded
    /// concurrently into the same file.
    pub async fn validate(
        &mut self,
        on_event: &(dyn Fn(RepairEvent) + Send + Sync),
    ) -> Result<usize, SyncError> {
        let server = self
            .distribution
            .server_by_id(&self.server_id)
            .ok_or_else(|| SyncError::InvalidServer(self.server_id.clone()))?;
        let mut mojang = MojangIndexProcessor::with_endpoints(
            self.common_dir.clone(),
            server.minecraft_version.clone(),
            self.endpoints.clone(),
        );
        mojang.init().await?;

        let num_stages = mojang.total_stages() + 1;
        let mut completed = 0;
        let mut stage_done = || {
            completed += 1;
            let percent = (completed * 100 / num_stages) as u8;
            on_event(RepairEvent::ValidateProgress { percent });
        };
        let m = mojang.validate(&mut stage_done).await?;
        let distro = validate_distribution(&self.distribution, &self.server_id).await?;
        stage_done();

        let mut seen = HashSet::new();
        self.invalid = [m.assets, m.libraries, m.client, m.misc, distro]
            .into_iter()
            .flatten()
            .filter(|a| seen.insert(a.path.clone()))
            .collect();
        let invalid_count = self.invalid.len();
        on_event(RepairEvent::ValidateComplete { invalid_count });
        Ok(invalid_count)
    }

    /// Downloads the invalid files, then runs the post-download step.
    ///
    /// A size or hash mismatch after download is logged, not an error;
    /// the next run downloads the file again.
    pub async fn download(
        &mut self,
        on_event: &(dyn Fn(RepairEvent) + Send + Sync),
    ) -> Result<(), SyncError> {
        let total = expected_download_size(&self.invalid);
        for asset in &self.invalid {
            tracing::debug!("Asset to download: {}", asset.id);
        }
        let last = AtomicU8::new(0);
        let progress = |downloaded: u64| {
            let percent = downloaded
                .saturating_mul(100)
                .checked_div(total)
                .map_or(100, |p| p.min(100) as u8);
            if last.swap(percent, Ordering::SeqCst) != percent {
                on_event(RepairEvent::DownloadProgress {
                    percent,
                    downloaded,
                    total,
                });
            }
        };
        let outcome = self
            .downloader
            .download_queue(&self.invalid, &progress)
            .await?;
        for (asset, file) in self.invalid.iter().zip(&outcome.files) {
            if asset.size != file.bytes {
                tracing::warn!(
                    "Got {} bytes for {} but expected {}.",
                    file.bytes,
                    asset.id,
                    asset.size
                );
            }
        }
        post_download(&self.distribution, &self.server_id, &self.common_dir).await?;
        on_event(RepairEvent::DownloadComplete);
        Ok(())
    }
}

/// Validates and, if anything is invalid, downloads. Returns the number of
/// files that were invalid.
pub async fn full_repair(
    common_dir: PathBuf,
    distribution: Arc<Distribution>,
    server_id: String,
    on_event: &(dyn Fn(RepairEvent) + Send + Sync),
) -> Result<usize, SyncError> {
    let mut repair = FullRepair::new(common_dir, distribution, server_id);
    let count = repair.validate(on_event).await?;
    if count > 0 {
        repair.download(on_event).await?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distribution::test_server::{Reply, serve};
    use crate::download::{DownloadConfig, HashAlgo, download_client, hash_bytes};
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::Duration;

    #[tokio::test]
    async fn full_repair_event_order() {
        let sha1 = |s: &str| hash_bytes(s.as_bytes(), HashAlgo::Sha1);
        let md5 = |s: &str| hash_bytes(s.as_bytes(), HashAlgo::Md5);
        let index = json!({"objects": {"a": {"hash": sha1("A"), "size": 1}, "a-copy": {"hash": sha1("A"), "size": 1}}})
            .to_string();
        let index_body = index.clone();
        let srv = serve(move |path, _| {
            let body = match path {
                "/index.json" => index_body.clone(),
                "/client.jar" => "CLIENT".into(),
                "/mod.jar" => "MOD".into(),
                "/servers.dat" => "DAT".into(),
                "/pack.zip" => "ZIP".into(),
                "/manifest.json" => "FABRIC".into(),
                p if p.starts_with("/res/") => "A".into(),
                _ => return Reply::Ok(404, Vec::new()),
            };
            Reply::Ok(200, body.into_bytes())
        })
        .await;
        let base = srv.base.clone();
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let vpath = common.join("versions/1.0/1.0.json");
        std::fs::create_dir_all(vpath.parent().unwrap()).unwrap();
        std::fs::write(
            &vpath,
            json!({
                "id": "1.0",
                "assetIndex": {"id": "1", "sha1": sha1(&index), "url": format!("{base}/index.json")},
                "downloads": {"client": {"sha1": sha1("CLIENT"), "size": 6, "url": format!("{base}/client.jar")}},
                "libraries": []
            })
            .to_string(),
        )
        .unwrap();
        let raw = json!({"servers": [{"id": "s", "address": "h", "minecraftVersion": "1.0", "modules": [
            {"id": "servers.dat", "type": "File", "artifact": {"size": 3, "url": format!("{base}/servers.dat"), "path": "servers.dat"}},
            {"id": "com.github.Dev:Pack:r1", "type": "File", "artifact": {"size": 3, "url": format!("{base}/pack.zip"), "path": "shaderpacks/Pack.zip"}},
            {"id": "g:mod:1", "type": "FabricMod", "artifact": {"size": 3, "MD5": md5("MOD"), "url": format!("{base}/mod.jar")}}
        ]}]});
        let distribution = Arc::new(
            Distribution::from_value(raw, &common, &tmp.path().join("instances")).unwrap(),
        );

        let events = Mutex::new(Vec::new());
        let on_event = |e: RepairEvent| events.lock().unwrap().push(e);
        let downloader = Downloader::new(
            download_client().clone(),
            DownloadConfig {
                retry_base_delay: Duration::ZERO,
                ..DownloadConfig::default()
            },
        );
        let mut repair = FullRepair::new(common.clone(), distribution.clone(), "s".into())
            .with_endpoints(MojangEndpoints {
                version_manifest: format!("{base}/no-manifest"),
                resources: format!("{base}/res"),
            })
            .with_downloader(downloader);
        // a + a-copy share a path: 1 asset, client, servers.dat, shaderpack, mod.
        assert_eq!(repair.validate(&on_event).await.unwrap(), 5);
        repair.download(&on_event).await.unwrap();

        let events = events.into_inner().unwrap();
        let validate: Vec<_> = events[..6].to_vec();
        assert_eq!(
            validate,
            [20, 40, 60, 80, 100]
                .map(|percent| RepairEvent::ValidateProgress { percent })
                .into_iter()
                .chain([RepairEvent::ValidateComplete { invalid_count: 5 }])
                .collect::<Vec<_>>()
        );
        assert_eq!(events.last(), Some(&RepairEvent::DownloadComplete));
        let progress: Vec<u8> = events[6..events.len() - 1]
            .iter()
            .map(|e| match e {
                RepairEvent::DownloadProgress { percent, total, .. } => {
                    assert_eq!(*total, 16);
                    *percent
                }
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(progress.last(), Some(&100));
        assert!(progress.windows(2).all(|w| w[0] != w[1]));

        let h = sha1("A");
        assert_eq!(
            std::fs::read_to_string(common.join("assets/objects").join(&h[..2]).join(&h)).unwrap(),
            "A"
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("instances/s/servers.dat")).unwrap(),
            "DAT"
        );

        // The shaderpack lands in the instance and the settings list sees it.
        let inst = tmp.path().join("instances/s");
        assert_eq!(
            std::fs::read_to_string(inst.join("shaderpacks/Pack.zip")).unwrap(),
            "ZIP"
        );
        let packs = crate::mods::shaderpacks::scan_for_shaderpacks(&inst);
        assert!(
            packs
                .iter()
                .any(|p| p.full_name == "Pack.zip" && p.name == "Pack")
        );

        // Everything is valid now: nothing to download.
        let mut again = FullRepair::new(common.clone(), distribution, "s".into()).with_endpoints(
            MojangEndpoints {
                version_manifest: format!("{base}/no-manifest"),
                resources: format!("{base}/res"),
            },
        );
        assert_eq!(again.validate(&|_| {}).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn unknown_server_fails_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let d = Arc::new(
            Distribution::from_value(json!({"servers": []}), tmp.path(), tmp.path()).unwrap(),
        );
        let err = full_repair(tmp.path().into(), d, "x".into(), &|_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, SyncError::InvalidServer(_)));
        assert_eq!(err.displayable(), None);
    }
}
