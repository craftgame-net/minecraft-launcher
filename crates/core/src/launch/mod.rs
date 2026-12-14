//! Game launch: JVM and game arguments, classpath,
//! natives, mod lists and the game process.
//!
//! [`build_launch_plan`] is pure apart from existence checks; it returns a
//! [`LaunchPlan`] that [`spawn`] turns into a running game.

mod args;
mod classpath;
pub mod manifest;
pub mod mods;
mod process;

use std::path::PathBuf;

pub use args::{
    LAUNCHER_NAME, authlib_injector_candidates, auto_connect_args, classpath_separator,
    evaluate_rule_object, redact_launch_arguments,
};
pub use classpath::{NativeJob, extract_natives, resolve_mojang_libraries};
pub use manifest::{VersionJson, is_library_compatible};
pub use mods::{ModSelection, resolve_mod_configuration};
pub use process::{
    GameEvent, GameProcess, MIN_LINGER, OutputWatcher, SpawnError, WatchEvent, is_game_launch_line,
    spawn,
};

use crate::config::{Account, Config, JavaConfig, ModMap};
use crate::distribution::platform::mc_version_at_least;
use crate::distribution::{ModuleType, Server};

/// `settings.game` values used by the launch. `launchDetached` is not
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSettings {
    pub res_width: i64,
    pub res_height: i64,
    pub fullscreen: bool,
    pub auto_connect: bool,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            res_width: 1280,
            res_height: 720,
            fullscreen: false,
            auto_connect: true,
        }
    }
}

impl GameSettings {
    pub fn from_config(config: &Config) -> Self {
        Self {
            res_width: config.game_width(),
            res_height: config.game_height(),
            fullscreen: config.fullscreen(),
            auto_connect: config.auto_connect(),
        }
    }
}

/// Everything the argument builder needs.
#[derive(Debug, Clone)]
pub struct LaunchContext {
    /// The distribution server; `id`, `minecraft_version`, `autoconnect`,
    /// `hostname`, `port` and `modules` are used.
    pub server: Server,
    /// Mojang version JSON of `server.minecraft_version`.
    pub vanilla: VersionJson,
    /// Forge or Fabric version JSON.
    pub mod_loader: VersionJson,
    pub account: Account,
    pub java: JavaConfig,
    pub game: GameSettings,
    /// The server's mod configuration (`modConfigurations[].mods`).
    pub mod_config: ModMap,
    /// `settings.launcher.dataDirectory`.
    pub data_dir: PathBuf,
    pub launcher_version: String,
    /// Platform name as used in the index (`win32`, `darwin`, `linux`).
    pub platform: String,
    /// Architecture name as used in the index (`x64`, `arm64`).
    pub arch: String,
    /// Temp natives directory, see [`new_native_dir`].
    pub native_dir: PathBuf,
    /// macOS dock icon (`-Xdock:icon`); skipped when `None`.
    pub dock_icon: Option<PathBuf>,
}

impl LaunchContext {
    /// Context for `server` from the saved config, for the running
    /// platform. `None` if the server has no Java config yet.
    pub fn from_config(
        config: &Config,
        server: &Server,
        vanilla: VersionJson,
        mod_loader: VersionJson,
        account: Account,
        launcher_version: &str,
    ) -> Option<Self> {
        use crate::distribution::platform::{current_arch, current_platform};
        Some(Self {
            java: config.java_config(&server.id)?,
            mod_config: config
                .mod_configuration(&server.id)
                .map(|c| c.mods)
                .unwrap_or_default(),
            server: server.clone(),
            vanilla,
            mod_loader,
            account,
            game: GameSettings::from_config(config),
            data_dir: config.data_directory(),
            launcher_version: launcher_version.to_owned(),
            platform: current_platform().to_owned(),
            arch: current_arch().to_owned(),
            native_dir: new_native_dir(),
            dock_icon: None,
        })
    }

    pub fn common_dir(&self) -> PathBuf {
        self.data_dir.join("common")
    }

    pub fn lib_dir(&self) -> PathBuf {
        self.common_dir().join("libraries")
    }

    /// `<dataDir>/instances/<serverId>`, the game's working directory.
    pub fn game_dir(&self) -> PathBuf {
        self.data_dir.join("instances").join(&self.server.id)
    }

    /// 1.13+ mod list.
    pub fn forge_mod_list_file(&self) -> PathBuf {
        self.game_dir().join("forgeMods.list")
    }

    /// Pre-1.13 Forge mod list.
    pub fn forge_mod_list_json(&self) -> PathBuf {
        self.game_dir().join("forgeModList.json")
    }

    pub fn liteloader_mod_list_json(&self) -> PathBuf {
        self.game_dir().join("liteloaderModList.json")
    }
}

/// `<tmp>/WCNatives/<32 random hex chars>`.
pub fn new_native_dir() -> PathBuf {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = (nanos ^ u128::from(std::process::id())).to_le_bytes();
    }
    Config::temp_native_folder().join(hex::encode(bytes))
}

/// A launch ready to run.
#[derive(Debug, Clone)]
pub struct LaunchPlan {
    pub executable: Option<PathBuf>,
    pub args: Vec<String>,
    pub game_dir: PathBuf,
    /// Temp natives directory, deleted when the game exits.
    pub native_dir: PathBuf,
    /// Mod list files to write: path and content.
    pub files: Vec<(PathBuf, String)>,
    /// Native jars and the directory to unpack each into.
    pub natives: Vec<(NativeJob, PathBuf)>,
}

impl LaunchPlan {
    /// Arguments with secrets masked, for logs.
    pub fn redacted_args(&self) -> Vec<String> {
        redact_launch_arguments(&self.args)
    }

    /// Creates the game dir, writes mod lists and extracts natives (blocking).
    pub fn prepare_files(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.game_dir)?;
        for (path, content) in &self.files {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, content)?;
        }
        std::fs::create_dir_all(&self.native_dir)?;
        for (job, dir) in &self.natives {
            extract_natives(std::slice::from_ref(job), dir)?;
        }
        Ok(())
    }
}

/// Builds arguments and the files to write for `ctx` (`ProcessBuilder.build`
/// without the side effects).
pub fn build_launch_plan(ctx: &LaunchContext) -> LaunchPlan {
    let lite_loader = mods::lite_loader_path(&ctx.mod_config, &ctx.server.modules);
    let selection = resolve_mod_configuration(&ctx.mod_config, &ctx.server.modules);
    let fabric = ctx
        .server
        .modules
        .iter()
        .any(|m| m.module_type == ModuleType::Fabric);
    let mut files = Vec::new();
    let modern = mc_version_at_least("1.13", &ctx.server.minecraft_version);
    if !modern {
        let absolute = mods::requires_absolute(&ctx.mod_loader.id);
        let common = ctx.common_dir();
        files.push((
            ctx.forge_mod_list_json(),
            mods::json_mod_list(true, &selection.f_mods, &common, absolute),
        ));
        if lite_loader.is_some() {
            let text = mods::json_mod_list(false, &selection.l_mods, &common, absolute);
            files.push((ctx.liteloader_mod_list_json(), text));
        }
    }
    let built = args::build_args(ctx, &selection, lite_loader.as_deref());
    let mut arguments = built.args;
    if modern
        && let Some((text, extra)) =
            mods::mod_list_args(fabric, &selection.f_mods, &ctx.forge_mod_list_file())
    {
        files.push((ctx.forge_mod_list_file(), text));
        arguments.extend(extra);
    }
    let natives_dir = built.natives_dir;
    LaunchPlan {
        executable: ctx.java.executable.as_ref().map(PathBuf::from),
        args: arguments,
        game_dir: ctx.game_dir(),
        native_dir: ctx.native_dir.clone(),
        files,
        natives: built
            .natives
            .into_iter()
            .map(|job| (job, natives_dir.clone()))
            .collect(),
    }
}

/// Builds the plan and starts the game.
pub async fn launch(ctx: &LaunchContext) -> Result<GameProcess, SpawnError> {
    spawn(build_launch_plan(ctx)).await
}

#[cfg(test)]
mod tests;
