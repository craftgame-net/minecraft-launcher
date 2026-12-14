//! Non-UI logic of the CraftGame Launcher.
//!
//! Each module covers one area: accounts, configuration, distribution
//! index, downloads, Java, game launch, mods and updates.

pub mod auth;
pub mod background;
pub mod config;
pub mod deeplink;
pub mod discord;
pub mod distribution;
pub mod download;
pub mod endpoints;
pub mod http;
pub mod java;
pub mod lang;
pub mod launch;
pub mod logging;
pub mod modrinth;
pub mod mods;
pub mod orchestrator;
pub mod paths;
pub mod policy;
pub mod profile;
pub mod server_status;
pub mod skin;
pub mod updater;

/// Launcher version, shared by the UI and the updater.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
