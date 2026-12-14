//! Modrinth client and launcher-managed mod tracking.
//!
//! # Layout on disk
//!
//! For a server `<id>` the instance directory is `<instanceDir>/<id>`
//! (see [`crate::distribution::Distribution::instance_dir`]).
//!
//! - Drop-in mods live in `<instance>/mods/` ([`mods_dir`]). Jars of the
//!   distribution (Forge/Fabric modules) are not stored there, so everything in
//!   this folder is user content. A jar named `x.jar.disabled` is a disabled
//!   mod: the loaders ignore it ([`set_enabled`] renames the file).
//! - The registry is `<instance>/modrinth.json` ([`registry_path`]), outside the
//!   mods folder so loaders never see it. Format (`camelCase`, version 1):
//!
//! ```json
//! { "version": 1,
//!   "mods": [ { "projectId": "AANobbMI", "versionId": "xyz", "slug": "sodium",
//!               "title": "Sodium", "versionNumber": "0.5.8",
//!               "fileName": "sodium-fabric-0.5.8.jar", "sha512": "…", "size": 123,
//!               "dependency": false, "dependencies": ["P7dR8mSH"] } ] }
//! ```
//!
//!   `fileName` is always the enabled name (`*.jar`), `dependency` is true when
//!   the mod was installed only because another mod required it, and
//!   `dependencies` lists the project ids this mod requires (used to drop
//!   dependencies nobody needs after an uninstall).
//!
//! Mods the server's index takes from Modrinth ([`source`]) are written to the
//! same registry with `server = true`: they cannot be updated or uninstalled
//! by the user. Those of type `File` live in `mods/` and count as `Managed`
//! for the guard; loader mods (`FabricMod`, `ForgeMod`) live in the common
//! directory, outside the guard's reach, and are never "missing" or scanned.
//!
//! The scanner only classifies jars ([`ModClass`]) and never deletes
//! anything. The launch-time policy that keeps unverified jars away from the
//! game lives in [`guard_mods`] (see the `guard` module docs); `FullRepair`
//! never touches the mods folder.

mod api;
#[cfg(test)]
pub(crate) mod fake;
mod guard;
mod manager;
mod registry;
mod scan;
pub mod source;
mod transport;

pub use api::{
    Dependency, DependencyType, ModrinthClient, PlannedMod, SearchHit, SearchIndex, SearchQuery,
    SearchResult, Target, Version, VersionFile, pick_best,
};
pub use guard::{
    GuardReport, IGNORED_DIR, IgnoreReason, IgnoredMod, VERDICTS_FILE, guard_mods, ignored_dir,
    restore_ignored, verdicts_path,
};
pub use manager::{InstallProgress, ModManager, UpdateAvailable};
pub use registry::{ManagedMod, Registry, mods_dir, registry_path, set_enabled, sync_server_mods};
pub use scan::{
    KnownMod, LocalJar, ModClass, ScanReport, ScannedMod, classify, hash_jar, list_jars,
};
pub use source::{ModrinthOrigin, ModrinthSource, RESOLUTIONS_FILE, resolve_index};
pub use transport::{Downloaded, ReqwestTransport, Transport};

/// Modrinth API v2 base URL.
pub const API_BASE: &str = "https://api.modrinth.com/v2";
/// Only files from this host are downloaded.
pub const CDN_PREFIX: &str = "https://cdn.modrinth.com/";
/// Registry file name inside the instance directory.
pub const REGISTRY_FILE: &str = "modrinth.json";
/// Suffix of a disabled mod.
pub const DISABLED_SUFFIX: &str = ".disabled";

/// Modrinth failure.
#[derive(Debug, thiserror::Error)]
pub enum ModrinthError {
    #[error(transparent)]
    Http(Box<crate::http::HttpError>),
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
    #[error("no compatible version of project {project_id}")]
    NoCompatibleVersion { project_id: String },
    #[error("version {version_id} has no downloadable .jar file")]
    NoJarFile { version_id: String },
    #[error("refusing to download from {0}")]
    UntrustedUrl(String),
    #[error("unsafe file name {0:?}")]
    UnsafeFileName(String),
    #[error("{0} already exists and is not managed by the launcher")]
    AlreadyExists(String),
    #[error("{file}: sha512 mismatch (expected {expected}, got {actual})")]
    HashMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("{file}: size mismatch (expected {expected}, got {actual})")]
    SizeMismatch {
        file: String,
        expected: u64,
        actual: u64,
    },
    #[error("module {module}: invalid Modrinth source: {message}")]
    InvalidSource { module: String, message: String },
    #[error("{project} {version}: Modrinth serves sha512 {actual}, the index pins {expected}")]
    PinMismatch {
        project: String,
        version: String,
        expected: String,
        actual: String,
    },
    #[error("project {0} is required by the server and cannot be changed")]
    ServerManaged(String),
    #[error("project {0} is not installed")]
    NotInstalled(String),
    #[error("invalid registry {path}: {message}")]
    Registry { path: String, message: String },
}

impl From<crate::http::HttpError> for ModrinthError {
    fn from(e: crate::http::HttpError) -> Self {
        Self::Http(Box::new(e))
    }
}

impl ModrinthError {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, ModrinthError>;

#[cfg(test)]
mod testutil;
