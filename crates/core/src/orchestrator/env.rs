//! What the orchestrator needs from the rest of the launcher.
//!
//! [`LaunchEnv`] is the seam for offline tests; [`DefaultEnv`] wires it to
//! the real distribution API, downloader, Java tools, auth and config.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::auth::AuthManager;
use crate::config::SharedConfig;
use crate::distribution::platform::current_platform;
use crate::distribution::{Distribution, DistributionApi, EffectiveJavaOptions};
use crate::download::{
    FullRepair, MojangIndexProcessor, RepairEvent, SyncError, load_mod_loader_version_json,
};
use crate::java::{
    discover_best_jvm_installation,
    download::{install_jdk, percent},
    ensure_java_dir_is_root, java_exec_from_root, validate_selected_jvm,
};
use crate::launch::{GameProcess, LaunchContext, VersionJson, launch};
use crate::modrinth::{IgnoredMod, ModrinthClient, guard_mods, restore_ignored, sync_server_mods};

/// Which part of the repair failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairStage {
    Validate,
    Download,
}

/// Failure of [`LaunchEnv::repair`].
#[derive(Debug)]
pub struct RepairError {
    pub stage: RepairStage,
    pub source: SyncError,
}

/// A started game and the player name it runs with.
#[derive(Debug)]
pub struct SpawnedGame {
    pub process: GameProcess,
    pub display_name: String,
}

/// Progress callback shared by the long steps.
pub type ProgressFn<'a> = &'a (dyn Fn(u8) + Send + Sync);
/// Repair event callback.
pub type RepairFn<'a> = &'a (dyn Fn(RepairEvent) + Send + Sync);

/// Side effects of a launch. Errors are plain strings: the orchestrator
/// logs them and shows lang texts.
pub trait LaunchEnv: Send + Sync {
    /// Reloads the distribution index (remote, local fallback) and runs the
    /// per-refresh work: mod config sync and Java settings.
    fn refresh_distribution(
        &self,
    ) -> impl Future<Output = Result<Arc<Distribution>, String>> + Send;

    /// Whether an account is selected.
    fn has_account(&self) -> bool;

    /// Saved Java executable of the server.
    fn java_executable(&self, server_id: &str) -> Option<String>;

    /// Saves the Java executable of the server.
    fn set_java_executable(&self, server_id: &str, executable: &str);

    /// The configured executable if it still fits, else the best installed
    /// Java. Returns the executable path.
    fn find_java(
        &self,
        configured: Option<&str>,
        options: &EffectiveJavaOptions,
    ) -> impl Future<Output = Option<PathBuf>> + Send;

    /// Downloads and unpacks a JDK. Returns the executable path.
    fn install_java(
        &self,
        options: &EffectiveJavaOptions,
        progress: ProgressFn<'_>,
    ) -> impl Future<Output = Result<PathBuf, String>> + Send;

    /// Validates all files, then downloads the invalid ones.
    fn repair(
        &self,
        distribution: Arc<Distribution>,
        server_id: &str,
        on_event: RepairFn<'_>,
    ) -> impl Future<Output = Result<usize, RepairError>> + Send;

    /// Vanilla and mod loader version JSONs (in this order).
    fn load_versions(
        &self,
        distribution: &Distribution,
        server_id: &str,
    ) -> impl Future<Output = Result<(Value, Value), SyncError>> + Send;

    /// Validates and refreshes the selected account's token.
    fn revalidate_session(&self) -> impl Future<Output = bool> + Send;

    /// Keeps unverified mod files away from the game (see
    /// [`crate::modrinth::guard_mods`]): moves them out of the mods folder
    /// and returns them. An error means the folder may still hold such
    /// files, so the launch must stop. The default checks nothing.
    fn guard_mods(
        &self,
        _server_id: &str,
    ) -> impl Future<Output = Result<Vec<IgnoredMod>, String>> + Send {
        async { Ok(Vec::new()) }
    }

    /// Puts the files moved by [`Self::guard_mods`] back. Called when the
    /// game has exited or the launch failed before the game started.
    fn restore_mods(&self, _server_id: &str) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Builds the launch plan with the refreshed account and starts the game.
    fn spawn_game(
        &self,
        distribution: Arc<Distribution>,
        server_id: &str,
        vanilla: Value,
        mod_loader: Value,
    ) -> impl Future<Output = Result<SpawnedGame, String>> + Send;
}

/// Writes the server-required Modrinth mods of every server into the registry
/// of its instance (`<instances>/<id>/modrinth.json`), so the Mods tab lists
/// them as managed by the server. A failure is logged: it only affects the
/// display, never the launch.
pub(crate) fn record_server_mods(instances_dir: &std::path::Path, distribution: &Distribution) {
    for server in &distribution.servers {
        let inst_dir = instances_dir.join(&server.id);
        if let Err(e) = sync_server_mods(&inst_dir, &server.modrinth_mods()) {
            tracing::warn!("Failed to record the server mods of {}: {e}", server.id);
        }
    }
}

/// The real environment.
pub struct DefaultEnv {
    config: SharedConfig,
    distribution: Arc<DistributionApi>,
    auth: AuthManager,
}

impl DefaultEnv {
    pub fn new(config: SharedConfig, distribution: Arc<DistributionApi>) -> Self {
        let auth = AuthManager::new(config.clone());
        Self {
            config,
            distribution,
            auth,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, crate::config::Config> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `<dataDir>/instances/<serverId>`, same as [`LaunchContext::game_dir`].
    fn instance_dir(&self, server_id: &str) -> PathBuf {
        self.lock()
            .data_directory()
            .join("instances")
            .join(server_id)
    }

    /// `onDistroRefresh`: mod configs and Java settings for every server,
    /// and the Modrinth mods the servers require in each instance registry.
    fn on_distro_refresh(&self, distribution: &Distribution) {
        let mut config = self.lock();
        record_server_mods(&config.data_directory().join("instances"), distribution);
        crate::mods::sync_config(&mut config, distribution);
        for server in &distribution.servers {
            let ram = server
                .java_options
                .as_ref()
                .and_then(|o| o.ram.as_ref())
                .and_then(|r| r.recommended);
            config.ensure_java_config(
                &server.id,
                server.effective_java_options.suggested_major,
                ram,
            );
        }
        if let Err(e) = config.save() {
            tracing::error!("Failed to save the configuration: {e}");
        }
    }
}

impl LaunchEnv for DefaultEnv {
    async fn refresh_distribution(&self) -> Result<Arc<Distribution>, String> {
        let distribution = self
            .distribution
            .refresh_distribution_or_fallback()
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "no distribution index is available".to_owned())?;
        self.on_distro_refresh(&distribution);
        Ok(distribution)
    }

    fn has_account(&self) -> bool {
        self.lock().account().is_some()
    }

    fn java_executable(&self, server_id: &str) -> Option<String> {
        self.lock().java_executable(server_id)
    }

    fn set_java_executable(&self, server_id: &str, executable: &str) {
        let mut config = self.lock();
        config.set_java_executable(server_id, Some(executable));
        if let Err(e) = config.save() {
            tracing::error!("Failed to save the configuration: {e}");
        }
    }

    async fn find_java(
        &self,
        configured: Option<&str>,
        options: &EffectiveJavaOptions,
    ) -> Option<PathBuf> {
        let platform = current_platform();
        if let Some(exe) = configured {
            let root = ensure_java_dir_is_root(exe, platform);
            if validate_selected_jvm(&root, &options.supported)
                .await
                .is_some()
            {
                return Some(PathBuf::from(exe));
            }
        }
        let data_dir = self.lock().data_directory();
        let best = discover_best_jvm_installation(&data_dir, &options.supported).await?;
        Some(java_exec_from_root(&best.path, platform))
    }

    async fn install_java(
        &self,
        options: &EffectiveJavaOptions,
        progress: ProgressFn<'_>,
    ) -> Result<PathBuf, String> {
        let data_dir = self.lock().data_directory();
        install_jdk(
            options.suggested_major,
            &data_dir,
            Some(options.distribution),
            |received, total| progress(percent(received, total).min(100) as u8),
        )
        .await
        .map_err(|e| e.to_string())
    }

    async fn repair(
        &self,
        distribution: Arc<Distribution>,
        server_id: &str,
        on_event: RepairFn<'_>,
    ) -> Result<usize, RepairError> {
        let common_dir = self.lock().common_directory();
        let mut repair = FullRepair::new(common_dir, distribution, server_id.to_owned());
        let invalid = repair
            .validate(on_event)
            .await
            .map_err(|source| RepairError {
                stage: RepairStage::Validate,
                source,
            })?;
        if invalid > 0 {
            repair
                .download(on_event)
                .await
                .map_err(|source| RepairError {
                    stage: RepairStage::Download,
                    source,
                })?;
        }
        Ok(invalid)
    }

    async fn load_versions(
        &self,
        distribution: &Distribution,
        server_id: &str,
    ) -> Result<(Value, Value), SyncError> {
        let common_dir = self.lock().common_directory();
        let server = distribution
            .server_by_id(server_id)
            .ok_or_else(|| SyncError::InvalidServer(server_id.to_owned()))?;
        let mod_loader = load_mod_loader_version_json(distribution, server_id, &common_dir).await?;
        let vanilla = MojangIndexProcessor::new(common_dir, server.minecraft_version.clone())
            .get_version_json()
            .await?;
        Ok((vanilla, mod_loader))
    }

    async fn revalidate_session(&self) -> bool {
        self.auth.validate_account().await
    }

    async fn guard_mods(&self, server_id: &str) -> Result<Vec<IgnoredMod>, String> {
        let inst_dir = self.instance_dir(server_id);
        guard_mods(&ModrinthClient::default(), &inst_dir)
            .await
            .map(|r| r.ignored)
            .map_err(|e| e.to_string())
    }

    async fn restore_mods(&self, server_id: &str) {
        let inst_dir = self.instance_dir(server_id);
        match tokio::task::spawn_blocking(move || restore_ignored(&inst_dir)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::error!("Failed to restore ignored mods: {e}"),
            Err(e) => tracing::error!("Restore task failed: {e}"),
        }
    }

    async fn spawn_game(
        &self,
        distribution: Arc<Distribution>,
        server_id: &str,
        vanilla: Value,
        mod_loader: Value,
    ) -> Result<SpawnedGame, String> {
        let server = distribution
            .server_by_id(server_id)
            .ok_or_else(|| format!("invalid server id {server_id}"))?;
        let vanilla = VersionJson::from_value(vanilla).map_err(|e| e.to_string())?;
        let mod_loader = VersionJson::from_value(mod_loader).map_err(|e| e.to_string())?;
        let ctx = {
            let config = self.lock();
            let account = config
                .account()
                .ok_or_else(|| "no account is selected".to_owned())?;
            LaunchContext::from_config(
                &config,
                server,
                vanilla,
                mod_loader,
                account,
                crate::VERSION,
            )
            .ok_or_else(|| format!("no Java settings for server {server_id}"))?
        };
        let display_name = ctx.account.display_name.clone();
        let process = launch(&ctx).await.map_err(|e| e.to_string())?;
        Ok(SpawnedGame {
            process,
            display_name,
        })
    }
}
