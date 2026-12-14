//! The launcher-managed registry (`modrinth.json`) and mod file paths.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{DISABLED_SUFFIX, ModrinthError, REGISTRY_FILE, Result};

/// `<instance>/mods`: where drop-in mods live.
pub fn mods_dir(inst_dir: &Path) -> PathBuf {
    inst_dir.join("mods")
}

/// `<instance>/modrinth.json`.
pub fn registry_path(inst_dir: &Path) -> PathBuf {
    inst_dir.join(REGISTRY_FILE)
}

/// Enables or disables a mod by renaming `x.jar` <-> `x.jar.disabled`.
/// `file_name` is the enabled name. Does nothing when already in that state.
pub fn set_enabled(inst_dir: &Path, file_name: &str, enabled: bool) -> Result<()> {
    check_file_name(file_name)?;
    let dir = mods_dir(inst_dir);
    let on = dir.join(file_name);
    let off = dir.join(format!("{file_name}{DISABLED_SUFFIX}"));
    let (from, to) = if enabled { (off, on) } else { (on, off) };
    if from.exists() {
        std::fs::rename(&from, &to)
            .map_err(|e| ModrinthError::io(format!("Failed to rename {}", from.display()), e))?;
    }
    Ok(())
}

/// A file name that is safe to join onto the mods dir.
pub(crate) fn check_file_name(name: &str) -> Result<()> {
    let bad = name.is_empty()
        || name.contains(['/', '\\', '\0'])
        || name == "."
        || name == ".."
        || !name.to_ascii_lowercase().ends_with(".jar");
    if bad {
        return Err(ModrinthError::UnsafeFileName(name.to_owned()));
    }
    Ok(())
}

/// A mod installed by the launcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedMod {
    pub project_id: String,
    pub version_id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub version_number: String,
    /// Enabled name, `*.jar`.
    pub file_name: String,
    /// Lower-case hex.
    pub sha512: String,
    #[serde(default)]
    pub size: u64,
    /// Installed only because another mod required it.
    #[serde(default)]
    pub dependency: bool,
    /// Project ids this mod requires.
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Required by the server's index (see [`super::source`]): the user can
    /// neither update nor uninstall it, and the launcher rewrites the entry
    /// from the index at every refresh. `dependency` then tells that the
    /// index did not name the mod itself.
    #[serde(default)]
    pub server: bool,
    /// Whether the jar lives in `<instance>/mods/` (`File` modules). Server
    /// mods of loader types (`FabricMod`, `ForgeMod`) live in the common
    /// directory, so the scanner, the guard and the "missing" list ignore
    /// them. Entries written before this field existed are in `mods/`.
    #[serde(default = "yes")]
    pub in_mods_dir: bool,
    /// Project logo on the Modrinth CDN, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

fn yes() -> bool {
    true
}

/// Content of `modrinth.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    pub version: u32,
    pub mods: Vec<ManagedMod>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            version: 1,
            mods: Vec::new(),
        }
    }
}

impl Registry {
    /// Reads the registry; a missing file is an empty registry.
    pub fn load(inst_dir: &Path) -> Result<Self> {
        let path = registry_path(inst_dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(ModrinthError::io(
                    format!("Failed to read {}", path.display()),
                    e,
                ));
            }
        };
        serde_json::from_str(&text).map_err(|e| ModrinthError::Registry {
            path: path.display().to_string(),
            message: e.to_string(),
        })
    }

    /// Writes atomically (temp file + rename).
    pub fn save(&self, inst_dir: &Path) -> Result<()> {
        let path = registry_path(inst_dir);
        let io = |e| ModrinthError::io(format!("Failed to write {}", path.display()), e);
        std::fs::create_dir_all(inst_dir).map_err(io)?;
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).expect("registry serializes");
        std::fs::write(&tmp, text).map_err(io)?;
        std::fs::rename(&tmp, &path).map_err(io)
    }

    pub fn get(&self, project_id: &str) -> Option<&ManagedMod> {
        self.mods.iter().find(|m| m.project_id == project_id)
    }

    /// Inserts or replaces the entry of the same project.
    pub fn upsert(&mut self, entry: ManagedMod) {
        match self
            .mods
            .iter_mut()
            .find(|m| m.project_id == entry.project_id)
        {
            Some(slot) => *slot = entry,
            None => self.mods.push(entry),
        }
    }

    pub fn remove(&mut self, project_id: &str) -> Option<ManagedMod> {
        let i = self.mods.iter().position(|m| m.project_id == project_id)?;
        Some(self.mods.remove(i))
    }

    /// Managed mods that require `project_id`.
    pub fn dependents_of(&self, project_id: &str) -> Vec<&ManagedMod> {
        self.mods
            .iter()
            .filter(|m| m.dependencies.iter().any(|d| d == project_id))
            .collect()
    }

    /// Removes dependency mods that no remaining mod requires, repeatedly.
    /// Returns them in removal order. Server mods stay.
    pub fn prune_orphans(&mut self) -> Vec<ManagedMod> {
        let mut removed = Vec::new();
        while let Some(id) = self
            .mods
            .iter()
            .find(|m| m.dependency && !m.server && self.dependents_of(&m.project_id).is_empty())
            .map(|m| m.project_id.clone())
        {
            removed.extend(self.remove(&id));
        }
        removed
    }
}

/// Makes the registry of one instance list exactly `mods` as the server's
/// entries (`server = true`): stale server entries are dropped, the others
/// are inserted or replaced (an entry of the same project that the user
/// installed is taken over). Nothing is written when nothing changes, and
/// an instance without server mods and without a registry stays untouched.
pub fn sync_server_mods(inst_dir: &Path, mods: &[ManagedMod]) -> Result<()> {
    if mods.is_empty() && !registry_path(inst_dir).exists() {
        return Ok(());
    }
    let mut reg = Registry::load(inst_dir)?;
    let before = reg.clone();
    reg.mods
        .retain(|m| !m.server || mods.iter().any(|n| n.project_id == m.project_id));
    for m in mods {
        debug_assert!(m.server);
        reg.upsert(m.clone());
    }
    if reg != before {
        reg.save(inst_dir)?;
    }
    Ok(())
}
