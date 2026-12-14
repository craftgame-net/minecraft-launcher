//! Install, update, uninstall and scan of Modrinth mods of one instance.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::api::{ModrinthClient, PlannedMod, Target, Version};
use super::registry::{ManagedMod, Registry, check_file_name, mods_dir};
use super::scan::{ScanReport, classify, list_jars};
use super::transport::Transport;
use super::{CDN_PREFIX, DISABLED_SUFFIX, ModrinthError, Result};

/// Progress of an install or update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    pub file_name: String,
    pub transferred: u64,
    /// 0 when unknown.
    pub total: u64,
    /// Position of this file in the plan, from 0.
    pub index: usize,
    pub count: usize,
}

/// A newer version of an installed mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAvailable {
    pub installed: ManagedMod,
    pub latest: Version,
}

/// Mod management for one instance directory (`<instanceDir>/<serverId>`).
pub struct ModManager<T> {
    client: ModrinthClient<T>,
    inst_dir: PathBuf,
}

impl<T: Transport> ModManager<T> {
    pub fn new(client: ModrinthClient<T>, inst_dir: PathBuf) -> Self {
        Self { client, inst_dir }
    }

    pub fn client(&self) -> &ModrinthClient<T> {
        &self.client
    }

    pub fn inst_dir(&self) -> &Path {
        &self.inst_dir
    }

    /// Managed mods.
    pub fn list(&self) -> Result<Vec<ManagedMod>> {
        Ok(Registry::load(&self.inst_dir)?.mods)
    }

    /// Fills the logo of user-installed mods that have none (installed
    /// before logos were stored). Best effort: a failed lookup is skipped.
    /// Returns the registry mods afterwards.
    pub async fn refresh_icons(&self) -> Result<Vec<ManagedMod>> {
        let mut reg = Registry::load(&self.inst_dir)?;
        let missing: Vec<String> = reg
            .mods
            .iter()
            .filter(|m| !m.server && m.icon_url.is_none())
            .map(|m| m.project_id.clone())
            .collect();
        let mut changed = false;
        for id in missing {
            let Ok(project) = self.client.project(&id).await else {
                continue;
            };
            if let Some(url) = project.icon_url
                && let Some(m) = reg.mods.iter_mut().find(|m| m.project_id == id)
            {
                m.icon_url = Some(url);
                changed = true;
            }
        }
        if changed {
            // Re-read so a concurrent change of the registry is not lost.
            let mut fresh = Registry::load(&self.inst_dir)?;
            for m in &reg.mods {
                if let Some(slot) = fresh.mods.iter_mut().find(|s| s.project_id == m.project_id)
                    && slot.icon_url.is_none()
                {
                    slot.icon_url = m.icon_url.clone();
                }
            }
            fresh.save(&self.inst_dir)?;
            return Ok(fresh.mods);
        }
        Ok(reg.mods)
    }

    /// Managed mods that require `project_id` (to warn before an uninstall).
    pub fn dependents_of(&self, project_id: &str) -> Result<Vec<ManagedMod>> {
        let reg = Registry::load(&self.inst_dir)?;
        Ok(reg.dependents_of(project_id).into_iter().cloned().collect())
    }

    /// Installs `project` (id or slug) with its required dependencies.
    /// Returns the mods written. Reinstalling an installed project updates it.
    pub async fn install(
        &self,
        project: &str,
        target: &Target,
        on_progress: &mut (dyn FnMut(&InstallProgress) + Send),
    ) -> Result<Vec<ManagedMod>> {
        let reg = Registry::load(&self.inst_dir)?;
        let installed: HashSet<String> = reg.mods.iter().map(|m| m.project_id.clone()).collect();
        let plan = self
            .client
            .resolve(project, target, &installed, false)
            .await?;
        if let Some(item) = plan
            .iter()
            .find(|p| reg.get(&p.version.project_id).is_some_and(|m| m.server))
        {
            return Err(ModrinthError::ServerManaged(
                item.version.project_id.clone(),
            ));
        }
        self.apply(plan, on_progress).await
    }

    /// Latest compatible versions of the managed mods that differ from the
    /// installed one. One batch request.
    pub async fn check_updates(&self, target: &Target) -> Result<Vec<UpdateAvailable>> {
        let reg = Registry::load(&self.inst_dir)?;
        // Server mods follow the index, not the latest version.
        let mods: Vec<ManagedMod> = reg.mods.into_iter().filter(|m| !m.server).collect();
        let hashes: Vec<String> = mods.iter().map(|m| m.sha512.clone()).collect();
        let latest = self.client.latest_by_hashes(&hashes, target).await?;
        Ok(mods
            .into_iter()
            .filter_map(|m| {
                let v = latest.get(&m.sha512)?;
                (v.id != m.version_id).then(|| UpdateAvailable {
                    latest: v.clone(),
                    installed: m,
                })
            })
            .collect())
    }

    /// Updates one managed mod to the best compatible version (and installs
    /// new required dependencies). The old file is removed after the new one
    /// is in place.
    pub async fn update(
        &self,
        project_id: &str,
        target: &Target,
        on_progress: &mut (dyn FnMut(&InstallProgress) + Send),
    ) -> Result<Vec<ManagedMod>> {
        let reg = Registry::load(&self.inst_dir)?;
        let current = reg
            .get(project_id)
            .ok_or_else(|| ModrinthError::NotInstalled(project_id.to_owned()))?;
        if current.server {
            return Err(ModrinthError::ServerManaged(project_id.to_owned()));
        }
        let installed: HashSet<String> = reg.mods.iter().map(|m| m.project_id.clone()).collect();
        let plan = self
            .client
            .resolve(project_id, target, &installed, current.dependency)
            .await?;
        self.apply(plan, on_progress).await
    }

    /// Removes a managed mod, then the dependency mods nobody needs anymore.
    /// Returns everything removed, the requested mod first.
    pub fn uninstall(&self, project_id: &str) -> Result<Vec<ManagedMod>> {
        let mut reg = Registry::load(&self.inst_dir)?;
        if reg.get(project_id).is_some_and(|m| m.server) {
            return Err(ModrinthError::ServerManaged(project_id.to_owned()));
        }
        let first = reg
            .remove(project_id)
            .ok_or_else(|| ModrinthError::NotInstalled(project_id.to_owned()))?;
        let mut removed = vec![first];
        removed.extend(reg.prune_orphans());
        // Registry first: a leftover file is harmless, a stale entry is not.
        reg.save(&self.inst_dir)?;
        for m in &removed {
            self.remove_files(&m.file_name)?;
        }
        Ok(removed)
    }

    /// Classifies the jars of the mods folder, asking Modrinth about the ones
    /// outside the registry.
    pub async fn scan(&self) -> Result<ScanReport> {
        let (jars, reg) = self.local_state().await?;
        // Jars outside the registry (by name), e.g. a renamed copy of a managed mod.
        let unknown: Vec<String> = jars
            .iter()
            .filter(|j| {
                !reg.mods.iter().any(|m| {
                    m.in_mods_dir && m.file_name == j.file_name.trim_end_matches(DISABLED_SUFFIX)
                })
            })
            .map(|j| j.sha512.clone())
            .collect();
        let known = self.client.versions_by_hashes(&unknown).await?;
        Ok(classify(jars, &reg, &known))
    }

    /// Like [`scan`](Self::scan) without network: foreign jars are `Unknown`.
    pub async fn scan_offline(&self) -> Result<ScanReport> {
        let (jars, reg) = self.local_state().await?;
        Ok(classify(jars, &reg, &Default::default()))
    }

    async fn local_state(&self) -> Result<(Vec<super::scan::LocalJar>, Registry)> {
        let dir = self.inst_dir.clone();
        let jars = tokio::task::spawn_blocking(move || list_jars(&dir))
            .await
            .map_err(|e| ModrinthError::io("scan task", std::io::Error::other(e)))??;
        Ok((jars, Registry::load(&self.inst_dir)?))
    }

    fn remove_files(&self, file_name: &str) -> Result<()> {
        check_file_name(file_name)?;
        let dir = mods_dir(&self.inst_dir);
        for name in [
            file_name.to_owned(),
            format!("{file_name}{DISABLED_SUFFIX}"),
        ] {
            match std::fs::remove_file(dir.join(&name)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ModrinthError::io(format!("Failed to remove {name}"), e)),
            }
        }
        Ok(())
    }

    async fn apply(
        &self,
        plan: Vec<PlannedMod>,
        on_progress: &mut (dyn FnMut(&InstallProgress) + Send),
    ) -> Result<Vec<ManagedMod>> {
        let count = plan.len();
        let mut done = Vec::new();
        for (index, item) in plan.into_iter().enumerate() {
            done.push(self.install_one(item, index, count, on_progress).await?);
        }
        Ok(done)
    }

    async fn install_one(
        &self,
        item: PlannedMod,
        index: usize,
        count: usize,
        on_progress: &mut (dyn FnMut(&InstallProgress) + Send),
    ) -> Result<ManagedMod> {
        let PlannedMod {
            version,
            as_dependency,
            requires,
        } = item;
        let file = version
            .files
            .iter()
            .find(|f| f.primary && f.filename.to_ascii_lowercase().ends_with(".jar"))
            .or_else(|| {
                version
                    .files
                    .iter()
                    .find(|f| f.filename.to_ascii_lowercase().ends_with(".jar"))
            })
            .ok_or_else(|| ModrinthError::NoJarFile {
                version_id: version.id.clone(),
            })?;
        check_file_name(&file.filename)?;
        if !file.url.starts_with(CDN_PREFIX) {
            return Err(ModrinthError::UntrustedUrl(file.url.clone()));
        }
        let expected = file
            .sha512()
            .ok_or_else(|| ModrinthError::NoJarFile {
                version_id: version.id.clone(),
            })?
            .to_ascii_lowercase();

        let mut reg = Registry::load(&self.inst_dir)?;
        let previous = reg.get(&version.project_id).cloned();
        let dir = mods_dir(&self.inst_dir);
        let enabled_path = dir.join(&file.filename);
        let disabled_path = dir.join(format!("{}{DISABLED_SUFFIX}", file.filename));
        // Keep the user's choice: an update of a disabled mod stays disabled.
        let was_disabled = previous.as_ref().is_some_and(|p| {
            dir.join(format!("{}{DISABLED_SUFFIX}", p.file_name))
                .exists()
        });
        let dest = if was_disabled {
            disabled_path.clone()
        } else {
            enabled_path.clone()
        };
        let same_file = previous
            .as_ref()
            .is_some_and(|p| p.file_name == file.filename);
        if !same_file && (enabled_path.exists() || disabled_path.exists()) {
            return Err(ModrinthError::AlreadyExists(file.filename.clone()));
        }

        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| ModrinthError::io(format!("Failed to create {}", dir.display()), e))?;
        let part = dir.join(format!("{}.part", file.filename));
        let mut report = |transferred, total| {
            on_progress(&InstallProgress {
                file_name: file.filename.clone(),
                transferred,
                total,
                index,
                count,
            })
        };
        let result = self
            .client
            .transport()
            .download(&file.url, &part, &mut report)
            .await;
        let verified = result.and_then(|got| {
            if file.size != 0 && got.size != file.size {
                return Err(ModrinthError::SizeMismatch {
                    file: file.filename.clone(),
                    expected: file.size,
                    actual: got.size,
                });
            }
            if !got.sha512.eq_ignore_ascii_case(&expected) {
                return Err(ModrinthError::HashMismatch {
                    file: file.filename.clone(),
                    expected: expected.clone(),
                    actual: got.sha512,
                });
            }
            Ok(got)
        });
        let got = match verified {
            Ok(g) => g,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        };
        tokio::fs::rename(&part, &dest)
            .await
            .map_err(|e| ModrinthError::io(format!("Failed to write {}", dest.display()), e))?;

        // Cosmetic data; a failed lookup must not fail the install.
        let previous_icon = previous.as_ref().and_then(|p| p.icon_url.clone());
        let (slug, title, icon_url) = match self.client.project(&version.project_id).await {
            Ok(p) => (p.slug, p.title, p.icon_url.or(previous_icon)),
            Err(_) => (String::new(), version.name.clone(), previous_icon),
        };
        let entry = ManagedMod {
            project_id: version.project_id.clone(),
            version_id: version.id.clone(),
            slug,
            title,
            version_number: version.version_number.clone(),
            file_name: file.filename.clone(),
            sha512: got.sha512,
            size: got.size,
            // Explicit install clears the flag; a dependency never sets it
            // on a mod the user installed.
            dependency: as_dependency && previous.as_ref().is_none_or(|p| p.dependency),
            dependencies: requires,
            server: false,
            in_mods_dir: true,
            icon_url,
        };
        reg.upsert(entry.clone());
        reg.save(&self.inst_dir)?;
        if let Some(p) = previous.filter(|p| p.file_name != entry.file_name) {
            self.remove_files(&p.file_name)?;
        }
        Ok(entry)
    }
}
