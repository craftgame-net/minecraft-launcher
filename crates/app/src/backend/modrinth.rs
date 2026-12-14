//! Modrinth actions of the Mods tab: target of the selected server, search,
//! install, update, uninstall, enable/disable and the overview of managed
//! mods and ignored jars. The pure mapping lives in free functions.

use std::sync::Arc;

use cgnml_core::distribution::{ModuleType, Server};
use cgnml_core::modrinth::{
    InstallProgress, ManagedMod, ModClass, ModManager, ModrinthClient, ScanReport, ScannedMod,
    SearchHit, SearchIndex, SearchQuery, Target, UpdateAvailable,
};

use super::{Inner, TARGET, lock, settings};
use crate::ui::backend::UiEvent;
use crate::ui::model::*;

/// Results per search.
const PAGE_SIZE: u32 = 10;

/// Modrinth loader id of a loader module, `None` for everything else.
pub fn loader_id(module_type: &ModuleType, group: &str) -> Option<&'static str> {
    match module_type {
        ModuleType::Fabric if group == "org.quiltmc" => Some("quilt"),
        ModuleType::Fabric => Some("fabric"),
        ModuleType::Forge | ModuleType::ForgeHosted if group == "net.neoforged" => Some("neoforge"),
        ModuleType::Forge | ModuleType::ForgeHosted => Some("forge"),
        _ => None,
    }
}

/// Game version and loader of a server, from its minecraft version and the
/// first loader module of its distribution entry.
pub fn target_of(server: &Server) -> Option<Target> {
    let loader = server.modules.iter().flat_map(|m| m.walk()).find_map(|m| {
        let group = m.maven.as_ref().map(|c| c.group.as_str()).unwrap_or("");
        loader_id(&m.module_type, group)
    })?;
    (!server.minecraft_version.is_empty()).then(|| Target {
        game_version: server.minecraft_version.clone(),
        loader: loader.to_owned(),
    })
}

fn ui_target(target: &Target) -> ModrinthTarget {
    ModrinthTarget {
        game_version: target.game_version.clone(),
        loader: target.loader.clone(),
    }
}

/// An empty query lists the most downloaded mods.
pub fn search_query(query: &str, target: &Target) -> SearchQuery {
    let query = query.trim();
    SearchQuery {
        query: query.to_owned(),
        game_version: Some(target.game_version.clone()),
        loader: Some(target.loader.clone()),
        index: if query.is_empty() {
            SearchIndex::Downloads
        } else {
            SearchIndex::Relevance
        },
        offset: 0,
        limit: PAGE_SIZE,
    }
}

pub fn hit_entry(hit: SearchHit) -> ModrinthHit {
    ModrinthHit {
        project_id: hit.project_id,
        title: hit.title,
        author: hit.author,
        downloads: hit.downloads,
        description: hit.description,
        icon_url: hit.icon_url,
    }
}

/// Overall percentage of an install plan: finished files plus the share of
/// the current one.
pub fn progress_percent(p: &InstallProgress) -> u8 {
    let count = p.count.max(1) as f64;
    let current = if p.total > 0 {
        (p.transferred as f64 / p.total as f64).min(1.0)
    } else {
        0.0
    };
    let done = ((p.index as f64 + current) / count * 100.0).floor();
    done.clamp(0.0, 100.0) as u8
}

pub fn progress_state(p: &InstallProgress) -> ModrinthProgress {
    let label = if p.count > 1 {
        format!("{} ({}/{})", p.file_name, p.index + 1, p.count)
    } else {
        p.file_name.clone()
    };
    ModrinthProgress {
        label,
        percent: progress_percent(p),
    }
}

/// Managed mods for the UI. `dependents` gives the titles of the mods that
/// require a project.
pub fn installed_entries(
    list: &[ManagedMod],
    scan: &ScanReport,
    updates: &[UpdateAvailable],
    dependents: impl Fn(&str) -> Vec<String>,
) -> Vec<ManagedModEntry> {
    list.iter()
        .map(|m| {
            let scanned = scan
                .mods
                .iter()
                .find(|s| s.managed.as_ref().map(|x| x.project_id.as_str()) == Some(&m.project_id));
            ManagedModEntry {
                project_id: m.project_id.clone(),
                title: m.title.clone(),
                version: m.version_number.clone(),
                enabled: scanned.is_none_or(|s| s.enabled),
                dependency: m.dependency,
                server: m.server,
                modified: scanned.is_some_and(|s| s.class == ModClass::ManagedModified),
                update: updates
                    .iter()
                    .find(|u| u.installed.project_id == m.project_id)
                    .map(|u| u.latest.version_number.clone()),
                dependents: dependents(&m.project_id),
                icon_url: m.icon_url.clone(),
            }
        })
        .collect()
}

/// Enabled jars the game will not load.
pub fn ignored_jars(scan: &ScanReport) -> Vec<IgnoredJar> {
    scan.mods
        .iter()
        .filter(|s: &&ScannedMod| s.enabled)
        .filter_map(|s| {
            let reason = match s.class {
                ModClass::Unknown => IgnoredReason::Unknown,
                ModClass::ManagedModified => IgnoredReason::Modified,
                ModClass::Managed | ModClass::KnownModrinth => return None,
            };
            Some(IgnoredJar {
                file: s.file_name.clone(),
                reason,
            })
        })
        .collect()
}

/// User-facing text of a Modrinth failure.
pub fn error_text(error: &cgnml_core::modrinth::ModrinthError) -> String {
    use cgnml_core::modrinth::ModrinthError as E;
    match error {
        E::Http(_) => "Нет связи с Modrinth. Проверьте интернет".into(),
        E::NoCompatibleVersion { .. } => "Нет подходящей версии для этого сервера".into(),
        E::ServerManaged(_) => crate::ui::strings::MR_SERVER.into(),
        E::AlreadyExists(name) => {
            format!("Файл {name} уже есть в mods и не из лаунчера")
        }
        other => format!("Ошибка: {other}"),
    }
}

enum Op {
    Install(String),
    Update(String),
    Uninstall(String),
}

struct Ctx {
    manager: ModManager<cgnml_core::modrinth::ReqwestTransport>,
    target: Option<Target>,
}

impl Inner {
    fn modrinth_ctx(&self, dist: &cgnml_core::distribution::Distribution, id: &str) -> Option<Ctx> {
        let server = dist.server_by_id(id)?;
        let inst = settings::instance_dir(&self.config(), id);
        Some(Ctx {
            manager: ModManager::new(ModrinthClient::default(), inst),
            target: target_of(server),
        })
    }

    async fn current_modrinth(&self) -> Option<Ctx> {
        let (dist, id) = self.selected_server_in().await?;
        self.modrinth_ctx(&dist, &id)
    }

    fn overview_event(
        ctx: &Ctx,
        scan: &ScanReport,
        updates: &[UpdateAvailable],
    ) -> Option<UiEvent> {
        let list = ctx.manager.list().ok()?;
        let installed = installed_entries(&list, scan, updates, |pid| {
            ctx.manager
                .dependents_of(pid)
                .map(|d| d.into_iter().map(|m| m.title).collect())
                .unwrap_or_default()
        });
        Some(UiEvent::ModrinthOverview {
            target: ctx.target.as_ref().map(ui_target),
            installed,
            ignored: ignored_jars(scan),
        })
    }

    /// Shows the disk state at once, then the one with Modrinth data
    /// (unknown-hash lookup and updates).
    pub(super) async fn modrinth_refresh(self: Arc<Self>) {
        let Some(ctx) = self.current_modrinth().await else {
            return;
        };
        let offline = ctx.manager.scan_offline().await.unwrap_or_default();
        if let Some(event) = Self::overview_event(&ctx, &offline, &[]) {
            self.emit(event);
        }
        // Logos of mods installed before they were stored.
        if let Err(e) = ctx.manager.refresh_icons().await {
            tracing::warn!(target: TARGET, "Modrinth icon refresh failed: {e}");
        }
        let scan = match ctx.manager.scan().await {
            Ok(scan) => scan,
            Err(e) => {
                tracing::warn!(target: TARGET, "Modrinth scan failed: {e}");
                return;
            }
        };
        let updates = match &ctx.target {
            Some(target) => ctx.manager.check_updates(target).await.unwrap_or_else(|e| {
                tracing::warn!(target: TARGET, "Modrinth update check failed: {e}");
                Vec::new()
            }),
            None => Vec::new(),
        };
        if let Some(event) = Self::overview_event(&ctx, &scan, &updates) {
            self.emit(event);
        }
    }

    pub(super) fn modrinth_search(self: &Arc<Self>, query: String, seq: u64) {
        let this = self.clone();
        let task = self.runtime.spawn(async move {
            let Some(ctx) = this.current_modrinth().await else {
                return;
            };
            let Some(target) = ctx.target else {
                this.emit(UiEvent::ModrinthResults {
                    seq,
                    hits: Vec::new(),
                });
                return;
            };
            let q = search_query(&query, &target);
            match ctx.manager.client().search(&q).await {
                Ok(result) => this.emit(UiEvent::ModrinthResults {
                    seq,
                    hits: result.hits.into_iter().map(hit_entry).collect(),
                }),
                Err(e) => {
                    tracing::warn!(target: TARGET, "Modrinth search failed: {e}");
                    this.emit(UiEvent::ModrinthSearchFailed {
                        seq,
                        message: error_text(&e),
                    });
                }
            }
        });
        // A newer request makes the running one useless.
        if let Some(old) = lock(&self.state).search.replace(task.abort_handle()) {
            old.abort();
        }
    }

    pub(super) fn modrinth_install(self: &Arc<Self>, project_id: String) {
        self.modrinth_run(Op::Install(project_id));
    }

    pub(super) fn modrinth_update(self: &Arc<Self>, project_id: String) {
        self.modrinth_run(Op::Update(project_id));
    }

    pub(super) fn modrinth_uninstall(self: &Arc<Self>, project_id: String) {
        self.modrinth_run(Op::Uninstall(project_id));
    }

    /// One install, update or uninstall at a time, never during a launch
    /// (the launch guard moves jars around).
    fn modrinth_run(self: &Arc<Self>, op: Op) {
        {
            let mut state = lock(&self.state);
            if state.modrinth_busy {
                return;
            }
            if state.launch.is_some() {
                drop(state);
                self.emit(UiEvent::ModrinthError(Some(
                    "Нельзя менять моды во время запуска".into(),
                )));
                return;
            }
            state.modrinth_busy = true;
        }
        let this = self.clone();
        self.runtime.spawn(async move {
            this.emit(UiEvent::ModrinthError(None));
            let result = this.modrinth_execute(op).await;
            lock(&this.state).modrinth_busy = false;
            this.emit(UiEvent::ModrinthProgress(None));
            if let Err(message) = result {
                this.emit(UiEvent::ModrinthError(Some(message)));
            }
            this.modrinth_refresh().await;
        });
    }

    async fn modrinth_execute(self: &Arc<Self>, op: Op) -> Result<(), String> {
        let ctx = self
            .current_modrinth()
            .await
            .ok_or_else(|| "Сервер не выбран".to_owned())?;
        if let Op::Uninstall(id) = &op {
            let removed = ctx.manager.uninstall(id).map_err(|e| error_text(&e))?;
            tracing::info!(target: TARGET, "Uninstalled {} mod file(s)", removed.len());
            return Ok(());
        }
        let target = ctx
            .target
            .clone()
            .ok_or_else(|| "Загрузчик сервера не определён".to_owned())?;
        let this = self.clone();
        let mut last = None;
        let mut on_progress = move |p: &InstallProgress| {
            let state = progress_state(p);
            if last.as_ref() != Some(&state) {
                last = Some(state.clone());
                this.emit(UiEvent::ModrinthProgress(Some(state)));
            }
        };
        self.emit(UiEvent::ModrinthProgress(Some(ModrinthProgress {
            label: String::new(),
            percent: 0,
        })));
        let done = match op {
            Op::Install(id) => ctx.manager.install(&id, &target, &mut on_progress).await,
            Op::Update(id) => ctx.manager.update(&id, &target, &mut on_progress).await,
            Op::Uninstall(_) => unreachable!("handled above"),
        }
        .map_err(|e| {
            tracing::warn!(target: TARGET, "Modrinth operation failed: {e}");
            error_text(&e)
        })?;
        tracing::info!(target: TARGET, "Installed or updated {} mod file(s)", done.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgnml_core::modrinth::{KnownMod, Version};

    fn managed(id: &str, title: &str) -> ManagedMod {
        ManagedMod {
            project_id: id.into(),
            version_id: format!("v-{id}"),
            slug: id.into(),
            title: title.into(),
            version_number: "1.0".into(),
            file_name: format!("{id}.jar"),
            sha512: format!("h-{id}"),
            size: 1,
            dependency: false,
            dependencies: vec![],
            server: false,
            in_mods_dir: true,
            icon_url: None,
        }
    }

    fn scanned(file: &str, class: ModClass, m: Option<ManagedMod>, enabled: bool) -> ScannedMod {
        ScannedMod {
            file_name: file.into(),
            path: file.into(),
            enabled,
            sha512: "x".into(),
            class,
            managed: m,
            known: None,
        }
    }

    #[test]
    fn loaders() {
        assert_eq!(
            loader_id(&ModuleType::Fabric, "net.fabricmc"),
            Some("fabric")
        );
        assert_eq!(loader_id(&ModuleType::Fabric, "org.quiltmc"), Some("quilt"));
        assert_eq!(
            loader_id(&ModuleType::Forge, "net.minecraftforge"),
            Some("forge")
        );
        assert_eq!(
            loader_id(&ModuleType::ForgeHosted, "net.neoforged"),
            Some("neoforge")
        );
        assert_eq!(loader_id(&ModuleType::ForgeMod, "net.minecraftforge"), None);
        assert_eq!(loader_id(&ModuleType::Library, "x"), None);
    }

    #[test]
    fn query_for_target() {
        let t = Target {
            game_version: "1.20.1".into(),
            loader: "forge".into(),
        };
        let empty = search_query("  ", &t);
        assert_eq!(empty.index, SearchIndex::Downloads);
        assert_eq!(empty.game_version.as_deref(), Some("1.20.1"));
        assert_eq!(empty.loader.as_deref(), Some("forge"));
        let q = search_query(" sodium ", &t);
        assert_eq!(q.query, "sodium");
        assert_eq!(q.index, SearchIndex::Relevance);
    }

    #[test]
    fn progress() {
        let p = |index, transferred, total, count| InstallProgress {
            file_name: "a.jar".into(),
            transferred,
            total,
            index,
            count,
        };
        assert_eq!(progress_percent(&p(0, 0, 100, 1)), 0);
        assert_eq!(progress_percent(&p(0, 50, 100, 1)), 50);
        assert_eq!(progress_percent(&p(1, 50, 100, 2)), 75);
        assert_eq!(progress_percent(&p(0, 5, 0, 2)), 0);
        assert_eq!(progress_percent(&p(0, 500, 100, 1)), 100);
        assert_eq!(progress_state(&p(1, 0, 0, 3)).label, "a.jar (2/3)");
        assert_eq!(progress_state(&p(0, 0, 0, 1)).label, "a.jar");
    }

    #[test]
    fn installed_and_ignored() {
        let a = managed("a", "Alpha");
        let b = managed("b", "Beta");
        let scan = ScanReport {
            mods: vec![
                scanned("a.jar", ModClass::Managed, Some(a.clone()), true),
                scanned(
                    "b.jar.disabled",
                    ModClass::ManagedModified,
                    Some(b.clone()),
                    false,
                ),
                scanned("c.jar", ModClass::Unknown, None, true),
                scanned("d.jar", ModClass::KnownModrinth, None, true),
                scanned("e.jar.disabled", ModClass::Unknown, None, false),
                scanned(
                    "f.jar",
                    ModClass::ManagedModified,
                    Some(managed("f", "F")),
                    true,
                ),
            ],
            missing: vec![],
        };
        let updates = [UpdateAvailable {
            installed: a.clone(),
            latest: Version {
                id: "v2".into(),
                project_id: "a".into(),
                name: String::new(),
                version_number: "2.0".into(),
                game_versions: vec![],
                loaders: vec![],
                version_type: "release".into(),
                date_published: String::new(),
                files: vec![],
                dependencies: vec![],
            },
        }];
        let entries = installed_entries(&[a, b], &scan, &updates, |id| {
            if id == "a" {
                vec!["Beta".into()]
            } else {
                vec![]
            }
        });
        assert_eq!(entries[0].update.as_deref(), Some("2.0"));
        assert_eq!(entries[0].dependents, vec!["Beta".to_owned()]);
        assert!(entries[0].enabled && !entries[0].modified);
        assert!(!entries[1].enabled && entries[1].modified);

        let ignored = ignored_jars(&scan);
        assert_eq!(
            ignored,
            vec![
                IgnoredJar {
                    file: "c.jar".into(),
                    reason: IgnoredReason::Unknown
                },
                IgnoredJar {
                    file: "f.jar".into(),
                    reason: IgnoredReason::Modified
                },
            ]
        );
        let _ = KnownMod {
            project_id: String::new(),
            version_id: String::new(),
            version_number: String::new(),
        };
    }
}
