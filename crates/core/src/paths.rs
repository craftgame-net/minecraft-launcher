//! Launcher directories.
//!
//! These paths must stay identical across launcher versions,
//! so existing users keep their config, accounts and downloaded files.

use std::path::{Path, PathBuf};

/// Application name; the launcher directory is named after it.
pub const APP_NAME: &str = "CraftGame Launcher";
/// Name of the `userData` directory before the 0.15 rename.
pub const LEGACY_APP_NAME: &str = "Minecraft";
/// Name of the game data directory inside [`sys_root`].
pub const DATA_DIR_NAME: &str = ".cgnml";

/// Root for the game data directory.
///
/// `APPDATA` wins on every OS when it is set and non-empty. Otherwise macOS uses `~/Library/Application Support`
/// and other systems use the home directory.
pub fn sys_root() -> PathBuf {
    sys_root_from(std::env::var_os("APPDATA").map(PathBuf::from), home_dir())
}

fn sys_root_from(appdata: Option<PathBuf>, home: PathBuf) -> PathBuf {
    match appdata {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ if cfg!(target_os = "macos") => home.join("Library").join("Application Support"),
        _ => home,
    }
}

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Default game data directory: `<sys_root>/.cgnml`.
///
/// It is also where logs and the legacy config file live, whatever
/// data directory the user configured.
pub fn data_path() -> PathBuf {
    sys_root().join(DATA_DIR_NAME)
}

/// Per-user application data directory.
///
/// Windows: `%APPDATA%`, Linux: `$XDG_CONFIG_HOME` or `~/.config`,
/// macOS: `~/Library/Application Support`.
pub fn app_data() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| home_dir().join(".config"))
}

/// Launcher directory: holds `config.json` and the
/// distribution cache.
pub fn launcher_dir() -> PathBuf {
    app_data().join(APP_NAME)
}

/// Path of the config file.
pub fn config_path() -> PathBuf {
    launcher_dir().join("config.json")
}

/// Config location used by launchers older than the launcher directory move.
pub fn legacy_config_path() -> PathBuf {
    data_path().join("config.json")
}

/// Log directory.
pub fn logs_dir() -> PathBuf {
    data_path().join("logs")
}

/// Moves the pre-0.15 launcher directory to its new name once.
///
/// Skipped on macOS: the case-insensitive filesystem makes `Minecraft`
/// match Mojang's own `minecraft` folder there, and no macOS build ever
/// used the legacy name with auto update.
pub fn migrate_legacy_launcher_dir() -> std::io::Result<bool> {
    if cfg!(target_os = "macos") {
        return Ok(false);
    }
    migrate_dir(&app_data().join(LEGACY_APP_NAME), &launcher_dir())
}

fn migrate_dir(legacy: &Path, new: &Path) -> std::io::Result<bool> {
    if !legacy.is_dir() || new.exists() {
        return Ok(false);
    }
    std::fs::rename(legacy, new)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appdata_wins_when_set() {
        let root = sys_root_from(Some("/appdata".into()), "/home/u".into());
        assert_eq!(root, PathBuf::from("/appdata"));
    }

    #[test]
    fn empty_appdata_counts_as_unset() {
        let root = sys_root_from(Some("".into()), "/home/u".into());
        if cfg!(target_os = "macos") {
            assert_eq!(root, PathBuf::from("/home/u/Library/Application Support"));
        } else {
            assert_eq!(root, PathBuf::from("/home/u"));
        }
    }

    #[test]
    fn migrates_only_when_new_dir_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join(LEGACY_APP_NAME);
        let new = tmp.path().join(APP_NAME);
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(legacy.join("config.json"), "{}").unwrap();

        assert!(migrate_dir(&legacy, &new).unwrap());
        assert!(new.join("config.json").exists());
        assert!(!legacy.exists());

        std::fs::create_dir(&legacy).unwrap();
        assert!(!migrate_dir(&legacy, &new).unwrap());
        assert!(legacy.exists());
    }
}
