//! Modrinth API v2 models and client.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::transport::{ReqwestTransport, Transport};
use super::{API_BASE, ModrinthError, Result};
use crate::http::parse_json;

/// Game version and mod loader the user plays with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Minecraft version, e.g. `1.20.1`.
    pub game_version: String,
    /// Modrinth loader id: `fabric`, `forge`, `neoforge`, `quilt`.
    pub loader: String,
}

/// Sort order of a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchIndex {
    #[default]
    Relevance,
    Downloads,
    Follows,
    Newest,
    Updated,
}

impl SearchIndex {
    fn as_str(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Downloads => "downloads",
            Self::Follows => "follows",
            Self::Newest => "newest",
            Self::Updated => "updated",
        }
    }
}

/// Parameters of a project search (`project_type=mod` is always applied).
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub query: String,
    pub game_version: Option<String>,
    pub loader: Option<String>,
    pub index: SearchIndex,
    pub offset: u32,
    /// Page size; Modrinth allows 1..=100 (0 means the server default, 10).
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SearchHit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub follows: u64,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub versions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SearchResult {
    pub hits: Vec<SearchHit>,
    pub offset: u32,
    pub limit: u32,
    pub total_hits: u32,
}

/// `GET /project/{id}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Project {
    pub id: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Long description in Markdown.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub project_type: String,
    #[serde(default)]
    pub client_side: String,
    #[serde(default)]
    pub server_side: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DependencyType {
    Required,
    Optional,
    Incompatible,
    Embedded,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Dependency {
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub dependency_type: DependencyType,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct VersionFile {
    /// `sha1` and `sha512`, lower-case hex.
    #[serde(default)]
    pub hashes: HashMap<String, String>,
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub size: u64,
}

impl VersionFile {
    pub fn sha512(&self) -> Option<&str> {
        self.hashes.get("sha512").map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    #[serde(default)]
    pub name: String,
    pub version_number: String,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    /// `release`, `beta` or `alpha`.
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub date_published: String,
    #[serde(default)]
    pub files: Vec<VersionFile>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

impl Version {
    /// The primary file, else the first one.
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files.iter().find(|f| f.primary).or(self.files.first())
    }

    /// Project ids of the required dependencies that name a project.
    pub(crate) fn required_deps(&self) -> impl Iterator<Item = &Dependency> {
        self.dependencies
            .iter()
            .filter(|d| d.dependency_type == DependencyType::Required)
    }
}

/// Best version: releases beat betas beat alphas, then the newest wins.
pub fn pick_best(versions: &[Version]) -> Option<&Version> {
    let rank = |v: &Version| match v.version_type.as_str() {
        "release" => 2,
        "beta" => 1,
        _ => 0,
    };
    versions
        .iter()
        .max_by(|a, b| (rank(a), &a.date_published).cmp(&(rank(b), &b.date_published)))
}

/// One mod of an install plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedMod {
    pub version: Version,
    /// Installed only because another mod requires it.
    pub as_dependency: bool,
    /// Project ids of its required dependencies.
    pub requires: Vec<String>,
}

/// Modrinth API client.
pub struct ModrinthClient<T = ReqwestTransport> {
    transport: T,
    base: String,
}

impl Default for ModrinthClient<ReqwestTransport> {
    fn default() -> Self {
        Self::new(ReqwestTransport)
    }
}

impl<T: Transport> ModrinthClient<T> {
    pub fn new(transport: T) -> Self {
        Self::with_base(transport, API_BASE)
    }

    pub fn with_base(transport: T, base: &str) -> Self {
        Self {
            transport,
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    pub(crate) fn transport(&self) -> &T {
        &self.transport
    }

    fn url(&self, segments: &[&str], params: &[(&str, String)]) -> String {
        let mut url = url::Url::parse(&self.base).expect("valid base URL");
        url.path_segments_mut()
            .expect("base URL can have a path")
            .pop_if_empty()
            .extend(segments);
        if !params.is_empty() {
            url.query_pairs_mut().extend_pairs(params);
        }
        url.into()
    }

    async fn get<R: serde::de::DeserializeOwned>(&self, url: String) -> Result<R> {
        let text = self.transport.get_text(&url).await?;
        Ok(parse_json(&text, &url)?)
    }

    async fn post<R: serde::de::DeserializeOwned>(&self, url: String, body: Value) -> Result<R> {
        let text = self.transport.post_json(&url, &body).await?;
        Ok(parse_json(&text, &url)?)
    }

    /// `GET /search`.
    pub async fn search(&self, q: &SearchQuery) -> Result<SearchResult> {
        let mut facets = vec![vec!["project_type:mod".to_owned()]];
        if let Some(v) = &q.game_version {
            facets.push(vec![format!("versions:{v}")]);
        }
        if let Some(l) = &q.loader {
            facets.push(vec![format!("categories:{l}")]);
        }
        let mut params = vec![
            ("query", q.query.clone()),
            ("facets", serde_json::to_string(&facets).expect("facets")),
            ("index", q.index.as_str().to_owned()),
            ("offset", q.offset.to_string()),
        ];
        if q.limit > 0 {
            params.push(("limit", q.limit.min(100).to_string()));
        }
        self.get(self.url(&["search"], &params)).await
    }

    /// `GET /project/{id|slug}`.
    pub async fn project(&self, id_or_slug: &str) -> Result<Project> {
        self.get(self.url(&["project", id_or_slug], &[])).await
    }

    /// `GET /project/{id}/version` filtered by loaders and game versions.
    /// The API returns the newest first.
    pub async fn project_versions(
        &self,
        id_or_slug: &str,
        game_versions: &[&str],
        loaders: &[&str],
    ) -> Result<Vec<Version>> {
        let mut params = Vec::new();
        if !loaders.is_empty() {
            params.push(("loaders", json!(loaders).to_string()));
        }
        if !game_versions.is_empty() {
            params.push(("game_versions", json!(game_versions).to_string()));
        }
        self.get(self.url(&["project", id_or_slug, "version"], &params))
            .await
    }

    /// `GET /project/{id|slug}/version/{id|number}`: one version of a
    /// project, named by its id or its version number.
    pub async fn project_version(&self, project: &str, version: &str) -> Result<Version> {
        self.get(self.url(&["project", project, "version", version], &[]))
            .await
    }

    /// `GET /version/{id}`.
    pub async fn version(&self, id: &str) -> Result<Version> {
        self.get(self.url(&["version", id], &[])).await
    }

    /// `POST /version_files`: versions by file hash (batch).
    /// The map is keyed by the requested (lower-case) sha512; unknown hashes
    /// are absent.
    pub async fn versions_by_hashes(&self, sha512: &[String]) -> Result<HashMap<String, Version>> {
        if sha512.is_empty() {
            return Ok(HashMap::new());
        }
        self.post(
            self.url(&["version_files"], &[]),
            json!({"hashes": sha512, "algorithm": "sha512"}),
        )
        .await
    }

    /// `POST /version_files/update`: the latest compatible version for each
    /// file hash (batch). Keyed by the requested sha512.
    pub async fn latest_by_hashes(
        &self,
        sha512: &[String],
        target: &Target,
    ) -> Result<HashMap<String, Version>> {
        if sha512.is_empty() {
            return Ok(HashMap::new());
        }
        self.post(
            self.url(&["version_files", "update"], &[]),
            json!({
                "hashes": sha512,
                "algorithm": "sha512",
                "loaders": [target.loader],
                "game_versions": [target.game_version],
            }),
        )
        .await
    }

    /// Best version of `project` for `target`.
    pub async fn best_version(&self, project: &str, target: &Target) -> Result<Version> {
        let versions = self
            .project_versions(project, &[&target.game_version], &[&target.loader])
            .await?;
        pick_best(&versions)
            .cloned()
            .ok_or_else(|| ModrinthError::NoCompatibleVersion {
                project_id: project.to_owned(),
            })
    }

    /// Plans the install of `project`: the root and all its required
    /// dependencies, recursively. Dependencies come before their dependents
    /// where the graph allows it.
    ///
    /// `installed` holds project ids that are already present; they are not
    /// planned again (the root is always planned). `root_as_dependency` is
    /// the flag of the root entry.
    pub async fn resolve(
        &self,
        project: &str,
        target: &Target,
        installed: &HashSet<String>,
        root_as_dependency: bool,
    ) -> Result<Vec<PlannedMod>> {
        let mut plan: Vec<PlannedMod> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        // (project id or slug, pinned version, as dependency)
        let mut queue = vec![(project.to_owned(), None::<String>, root_as_dependency)];
        let mut root = true;
        while let Some((proj, pinned, as_dep)) = queue.pop() {
            let version = match &pinned {
                Some(id) => self.version(id).await?,
                None => self.best_version(&proj, target).await?,
            };
            if !seen.insert(version.project_id.clone()) {
                continue;
            }
            if !root && installed.contains(&version.project_id) {
                continue;
            }
            root = false;
            let mut requires = Vec::new();
            for dep in version.required_deps() {
                let (proj, ver) = (dep.project_id.clone(), dep.version_id.clone());
                if let Some(p) = &proj {
                    requires.push(p.clone());
                    if installed.contains(p) || seen.contains(p) {
                        continue;
                    }
                }
                match (proj, ver) {
                    (Some(p), v) => queue.push((p, v, true)),
                    (None, Some(v)) => {
                        // Only the version is known; learn its project.
                        let dv = self.version(&v).await?;
                        requires.push(dv.project_id.clone());
                        if !installed.contains(&dv.project_id) && !seen.contains(&dv.project_id) {
                            queue.push((dv.project_id.clone(), Some(v), true));
                        }
                    }
                    (None, None) => {}
                }
            }
            plan.push(PlannedMod {
                version,
                as_dependency: as_dep,
                requires,
            });
        }
        plan.reverse();
        Ok(plan)
    }
}
