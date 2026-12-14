//! Classification of the jars in the mods folder. Data only: nothing here
//! (or in repair/launch) deletes or blocks a jar.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};

use super::api::Version;
use super::registry::{ManagedMod, Registry, mods_dir};
use super::{DISABLED_SUFFIX, ModrinthError, Result};

/// How a jar relates to Modrinth and the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModClass {
    /// In the registry and the hash matches.
    Managed,
    /// In the registry, the hash differs.
    ManagedModified,
    /// Not in the registry, the hash resolves on Modrinth.
    KnownModrinth,
    Unknown,
}

/// Modrinth identity of a known jar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownMod {
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedMod {
    /// Name on disk (may end with `.disabled`).
    pub file_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub sha512: String,
    pub class: ModClass,
    /// Registry entry for `Managed` and `ManagedModified`.
    pub managed: Option<ManagedMod>,
    /// Modrinth match for `KnownModrinth` (and for `Managed*` when known).
    pub known: Option<KnownMod>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanReport {
    pub mods: Vec<ScannedMod>,
    /// Registry entries whose file is gone.
    pub missing: Vec<ManagedMod>,
}

/// Streamed sha512 of a file, lower-case hex. Blocking.
pub fn hash_jar(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut h = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex::encode(h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// A jar on disk with its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalJar {
    pub file_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub sha512: String,
}

impl LocalJar {
    /// Name with the `.disabled` suffix removed.
    fn base_name(&self) -> &str {
        self.file_name
            .strip_suffix(DISABLED_SUFFIX)
            .unwrap_or(&self.file_name)
    }
}

/// Lists and hashes `*.jar` and `*.jar.disabled` of the mods dir, sorted by
/// name. A missing folder is an empty list. Blocking.
pub fn list_jars(inst_dir: &Path) -> Result<Vec<LocalJar>> {
    let dir = mods_dir(inst_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ModrinthError::io(
                format!("Failed to read {}", dir.display()),
                e,
            ));
        }
    };
    let mut jars = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        let enabled = lower.ends_with(".jar");
        if !enabled && !lower.ends_with(&format!(".jar{DISABLED_SUFFIX}")) {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let sha512 = hash_jar(&path)
            .map_err(|e| ModrinthError::io(format!("Failed to hash {}", path.display()), e))?;
        jars.push(LocalJar {
            file_name: name,
            path,
            enabled,
            sha512,
        });
    }
    jars.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    Ok(jars)
}

/// Classifies `jars`. `known` maps sha512 to the Modrinth version (from
/// `versions_by_hashes`); pass an empty map to skip the lookup.
pub fn classify(
    jars: Vec<LocalJar>,
    registry: &Registry,
    known: &HashMap<String, Version>,
) -> ScanReport {
    let mut report = ScanReport::default();
    let mut present = Vec::new();
    for jar in jars {
        let entry = registry
            .mods
            .iter()
            .find(|m| m.in_mods_dir && m.file_name == jar.base_name());
        let version = known.get(&jar.sha512);
        let known_mod = version.map(|v| KnownMod {
            project_id: v.project_id.clone(),
            version_id: v.id.clone(),
            version_number: v.version_number.clone(),
        });
        let class = match entry {
            Some(m) => {
                present.push(m.project_id.clone());
                if m.sha512.eq_ignore_ascii_case(&jar.sha512) {
                    ModClass::Managed
                } else {
                    ModClass::ManagedModified
                }
            }
            None if known_mod.is_some() => ModClass::KnownModrinth,
            None => ModClass::Unknown,
        };
        report.mods.push(ScannedMod {
            file_name: jar.file_name,
            path: jar.path,
            enabled: jar.enabled,
            sha512: jar.sha512,
            class,
            managed: entry.cloned(),
            known: known_mod,
        });
    }
    report.missing = registry
        .mods
        .iter()
        .filter(|m| m.in_mods_dir && !present.contains(&m.project_id))
        .cloned()
        .collect();
    report
}
