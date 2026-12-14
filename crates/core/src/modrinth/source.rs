//! Modrinth sources of distribution modules.
//!
//! The index owner can name a Modrinth file instead of writing the artifact
//! (url, size, hash) by hand. The format is:
//!
//! ```json
//! { "id": "sodium", "type": "FabricMod",
//!   "modrinth": { "project": "sodium", "version": "mc1.21-0.6.0", "sha512": "…" } }
//! ```
//!
//! [`resolve_index`] runs on the raw index before it is parsed. It turns each
//! such module into an ordinary module (synthetic Maven id, artifact with
//! `url`, `size` and `SHA512`) and appends the required dependencies as extra
//! top-level modules, so download, repair, classpath and mod handling need no
//! special case. Every produced module also gets a `modrinthResolved` object
//! ([`ModrinthOrigin`]) that tells the launcher the module is server-managed.
//!
//! Resolutions are cached in [`RESOLUTIONS_FILE`], keyed by project, version,
//! Minecraft version and loader. A cached resolution is used without any
//! request, so a launch works offline once the index was resolved.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::api::{ModrinthClient, Target, Version};
use super::registry::{ManagedMod, check_file_name};
use super::transport::Transport;
use super::{CDN_PREFIX, ModrinthError, Result};
use crate::http::HttpError;

/// Resolution cache, next to `distribution.json`.
pub const RESOLUTIONS_FILE: &str = "modrinth-resolutions.json";
/// Maven group of the synthetic ids (Modrinth's own Maven group).
pub const MAVEN_GROUP: &str = "maven.modrinth";
/// Folder (relative to the instance) of `File` modules from Modrinth.
const FILE_DIR: &str = "mods";

/// The `modrinth` object of a module.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModrinthSource {
    /// Project id or slug.
    pub project: String,
    /// Version id or version number. Required: a floating "latest" would
    /// change what players run without a change of the index.
    pub version: String,
    /// Optional pin: the sha512 the file must have (128 hex digits).
    #[serde(default)]
    pub sha512: Option<String>,
    /// Modrinth loader. Defaults to `fabric` for `FabricMod`, `forge` for
    /// `ForgeMod` and the server's loader module for `File`.
    #[serde(default)]
    pub loader: Option<String>,
    /// `File` only: put the file into this instance folder instead of
    /// `mods/` (`shaderpacks` or `resourcepacks`). The file may then be a
    /// `.zip` or `.jar`, it is not a mod, and dependencies are not resolved.
    #[serde(default)]
    pub dir: Option<String>,
    /// With `dir`: the local file name, so it stays the same across versions.
    #[serde(default, rename = "saveAs")]
    pub save_as: Option<String>,
}

/// Instance folders a `File` module may target with `dir`.
pub const PACK_DIRS: [&str; 2] = ["shaderpacks", "resourcepacks"];

/// Where a module of the distribution came from, as the launcher records it
/// (written into the module as `modrinthResolved`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModrinthOrigin {
    pub project_id: String,
    pub version_id: String,
    pub slug: String,
    pub title: String,
    pub version_number: String,
    /// File name on Modrinth (`*.jar`).
    pub file_name: String,
    /// Lower-case hex.
    pub sha512: String,
    pub size: u64,
    /// The index did not name this mod: it was added as a required
    /// dependency of another one.
    #[serde(default)]
    pub dependency: bool,
    /// Project ids this mod requires.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Project logo on the Modrinth CDN, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    /// Instance folder of a shader or resource pack (not a mod): such a
    /// module stays out of the managed-mod registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

impl ModrinthOrigin {
    /// The registry entry of this server mod.
    pub fn to_managed(&self, in_mods_dir: bool) -> ManagedMod {
        ManagedMod {
            project_id: self.project_id.clone(),
            version_id: self.version_id.clone(),
            slug: self.slug.clone(),
            title: self.title.clone(),
            version_number: self.version_number.clone(),
            file_name: self.file_name.clone(),
            sha512: self.sha512.clone(),
            size: self.size,
            dependency: self.dependency,
            dependencies: self.requires.clone(),
            server: true,
            in_mods_dir,
            icon_url: self.icon_url.clone(),
        }
    }
}

/// One resolved file with the URL to download it from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resolved {
    origin: ModrinthOrigin,
    url: String,
}

impl Resolved {
    /// A cache entry is used only when it still passes the checks of a fresh
    /// resolution.
    fn is_sound(&self, pack: bool) -> bool {
        self.url.starts_with(CDN_PREFIX)
            && is_hex(&self.origin.sha512, 128)
            && check_name(&self.origin.file_name, pack).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resolution {
    root: Resolved,
    deps: Vec<Resolved>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, Resolution>,
}

fn load_cache(path: &Path) -> CacheFile {
    let Ok(text) = std::fs::read_to_string(path) else {
        return CacheFile::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        // Only costs a lookup; never fail a launch on it.
        tracing::warn!("Ignoring invalid {}: {e}", path.display());
        CacheFile::default()
    })
}

fn save_cache(path: &Path, cache: &CacheFile) -> Result<()> {
    let io = |e| ModrinthError::io(format!("Failed to write {}", path.display()), e);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(cache).expect("cache serializes");
    std::fs::write(&tmp, text).map_err(io)?;
    std::fs::rename(&tmp, path).map_err(io)
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A name that is a safe single Maven path component.
fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() || out.chars().all(|c| c == '.') {
        "_".to_owned()
    } else {
        out
    }
}

/// `maven.modrinth:<slug>:<version number>`.
fn maven_id(origin: &ModrinthOrigin) -> String {
    format!(
        "{MAVEN_GROUP}:{}:{}",
        sanitize(&origin.slug),
        sanitize(&origin.version_number)
    )
}

/// `maven.modrinth:<slug>` (the key of the mod in the mod configuration).
fn versionless_id(slug: &str) -> String {
    format!("{MAVEN_GROUP}:{}", sanitize(slug))
}

fn invalid(module: &str, message: impl Into<String>) -> ModrinthError {
    ModrinthError::InvalidSource {
        module: module.to_owned(),
        message: message.into(),
    }
}

/// A plain file name ending in `.jar` (or `.zip` too when `pack`).
fn check_name(name: &str, pack: bool) -> Result<()> {
    if pack {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".zip") && check_file_name(&format!("{name}.jar")).is_ok() {
            return Ok(());
        }
    }
    check_file_name(name)
}

/// The primary `.jar` of a version (else the first one), with all checks.
/// With `pack` a `.zip` is accepted too (shader and resource packs).
fn pick_file(version: &Version, pack: bool) -> Result<(&super::api::VersionFile, String)> {
    let is_jar = |f: &&super::api::VersionFile| {
        let name = f.filename.to_ascii_lowercase();
        name.ends_with(".jar") || (pack && name.ends_with(".zip"))
    };
    let file = version
        .files
        .iter()
        .filter(is_jar)
        .find(|f| f.primary)
        .or_else(|| version.files.iter().find(is_jar))
        .ok_or_else(|| ModrinthError::NoJarFile {
            version_id: version.id.clone(),
        })?;
    check_name(&file.filename, pack)?;
    if !file.url.starts_with(CDN_PREFIX) {
        return Err(ModrinthError::UntrustedUrl(file.url.clone()));
    }
    let sha512 = file
        .sha512()
        .map(str::to_ascii_lowercase)
        .filter(|h| is_hex(h, 128))
        .ok_or_else(|| ModrinthError::NoJarFile {
            version_id: version.id.clone(),
        })?;
    Ok((file, sha512))
}

async fn resolved_from<T: Transport>(
    client: &ModrinthClient<T>,
    version: &Version,
    requires: Vec<String>,
    dependency: bool,
    pack: bool,
) -> Result<Resolved> {
    let (file, sha512) = pick_file(version, pack)?;
    let project = client.project(&version.project_id).await?;
    Ok(Resolved {
        url: file.url.clone(),
        origin: ModrinthOrigin {
            project_id: version.project_id.clone(),
            version_id: version.id.clone(),
            slug: project.slug,
            title: project.title,
            version_number: version.version_number.clone(),
            file_name: file.filename.clone(),
            sha512,
            size: file.size,
            dependency,
            requires,
            icon_url: project.icon_url,
            dir: None,
        },
    })
}

fn is_not_found(e: &ModrinthError) -> bool {
    matches!(e, ModrinthError::Http(h) if matches!(**h, HttpError::Status { code: 404, .. }))
}

/// Fetches the pinned version and walks its required dependencies.
///
/// A dependency with a `version_id` uses exactly that version, otherwise the
/// best version for `target`. Optional, embedded and incompatible
/// dependencies are ignored. Each project appears once (cycles end).
async fn resolve_from_network<T: Transport>(
    client: &ModrinthClient<T>,
    module: &str,
    src: &ModrinthSource,
    target: &Target,
) -> Result<Resolution> {
    let pack = src.dir.is_some();
    let root_version = match client.project_version(&src.project, &src.version).await {
        Ok(v) => v,
        Err(e) if is_not_found(&e) => {
            return Err(invalid(
                module,
                format!(
                    "version {} of project {} not found",
                    src.version, src.project
                ),
            ));
        }
        Err(e) => return Err(e),
    };
    if !root_version.game_versions.contains(&target.game_version)
        || !root_version.loaders.contains(&target.loader)
    {
        tracing::warn!(
            "{} {} is not tagged for Minecraft {} / {}",
            src.project,
            root_version.version_number,
            target.game_version,
            target.loader
        );
    }
    if pack {
        // A shader or resource pack: its dependencies (Iris, Sodium, ...) are
        // mods that the index names itself; never add them as pack files.
        let root = resolved_from(client, &root_version, Vec::new(), false, true).await?;
        return Ok(Resolution {
            root,
            deps: Vec::new(),
        });
    }
    let mut seen: HashSet<String> = HashSet::from([root_version.project_id.clone()]);
    let mut queue: VecDeque<(Version, bool)> = VecDeque::from([(root_version, false)]);
    let mut out: Vec<Resolved> = Vec::new();
    while let Some((version, dependency)) = queue.pop_front() {
        let mut requires = Vec::new();
        for dep in version.required_deps() {
            if let Some(p) = &dep.project_id {
                requires.push(p.clone());
                if seen.contains(p) {
                    continue;
                }
            }
            let dv = match (&dep.version_id, &dep.project_id) {
                (Some(v), _) => client.version(v).await?,
                (None, Some(p)) => client.best_version(p, target).await?,
                (None, None) => continue,
            };
            if dep.project_id.is_none() {
                requires.push(dv.project_id.clone());
            }
            if seen.insert(dv.project_id.clone()) {
                queue.push_back((dv, true));
            }
        }
        out.push(resolved_from(client, &version, requires, dependency, false).await?);
    }
    let root = out.remove(0);
    Ok(Resolution { root, deps: out })
}

fn type_loader(module_type: &str, server_loader: Option<&str>) -> Option<String> {
    match module_type {
        "FabricMod" => Some("fabric".to_owned()),
        "ForgeMod" => Some("forge".to_owned()),
        "File" => server_loader.map(str::to_owned),
        _ => None,
    }
}

/// `fabric` or `forge`, from the server's loader module.
fn server_loader(modules: &[Value]) -> Option<&'static str> {
    modules
        .iter()
        .find_map(|m| match m.get("type").and_then(Value::as_str) {
            Some("Fabric") => Some("fabric"),
            Some("Forge" | "ForgeHosted") => Some("forge"),
            _ => None,
        })
}

fn module_label(m: &Value) -> String {
    ["id", "name"]
        .iter()
        .find_map(|k| m.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or("?")
        .to_owned()
}

/// Paths (indexes per nesting level) of the modules that declare a source.
/// Also removes any `modrinthResolved` the index brought: only the resolver
/// may set it.
fn collect_sources(modules: &mut [Value], prefix: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
    for (i, m) in modules.iter_mut().enumerate() {
        let Some(obj) = m.as_object_mut() else {
            continue;
        };
        obj.remove("modrinthResolved");
        prefix.push(i);
        if obj.get("modrinth").is_some_and(|v| !v.is_null()) {
            out.push(prefix.clone());
        }
        if let Some(Value::Array(subs)) = obj.get_mut("subModules") {
            collect_sources(subs, prefix, out);
        }
        prefix.pop();
    }
}

fn module_at<'a>(modules: &'a mut [Value], path: &[usize]) -> &'a mut Map<String, Value> {
    let (first, rest) = path.split_first().expect("non-empty path");
    let m = &mut modules[*first];
    if rest.is_empty() {
        m.as_object_mut().expect("collected as an object")
    } else {
        let subs = m["subModules"].as_array_mut().expect("collected path");
        module_at(subs, rest)
    }
}

/// Every module of the tree (handwritten ones included), shallow copies of
/// the fields the dedupe needs.
fn walk<'a>(modules: &'a [Value], out: &mut Vec<&'a Value>) {
    for m in modules {
        out.push(m);
        if let Some(Value::Array(subs)) = m.get("subModules") {
            walk(subs, out);
        }
    }
}

fn artifact_json(r: &Resolved, path: Option<String>) -> Value {
    let mut artifact = json!({
        "size": r.origin.size,
        "url": r.url,
        "SHA512": r.origin.sha512,
    });
    if let Some(path) = path {
        artifact["path"] = json!(path);
    }
    artifact
}

fn origin_json(o: &ModrinthOrigin) -> Value {
    serde_json::to_value(o).expect("origin serializes")
}

/// Validates `dir` / `saveAs` of a source and returns the `dir`.
fn check_pack_target<'a>(
    label: &str,
    module_type: &str,
    src: &'a ModrinthSource,
) -> Result<Option<&'a str>> {
    let Some(dir) = src.dir.as_deref() else {
        if src.save_as.is_some() {
            return Err(invalid(label, "`saveAs` needs `dir`"));
        }
        return Ok(None);
    };
    if module_type != "File" {
        return Err(invalid(label, "`dir` is only allowed on a File module"));
    }
    if !PACK_DIRS.contains(&dir) {
        return Err(invalid(
            label,
            format!("`dir` must be one of {}", PACK_DIRS.join(", ")),
        ));
    }
    if let Some(name) = &src.save_as
        && check_name(name, true).is_err()
    {
        return Err(invalid(
            label,
            "`saveAs` must be a plain *.zip or *.jar file name",
        ));
    }
    Ok(Some(dir))
}

/// Resolves the Modrinth sources of an index (see the module docs).
///
/// Returns the index unchanged, without touching the disk or the network,
/// when no module declares a source. Errors are hard: a pin mismatch, an
/// unknown version, a file outside the Modrinth CDN, a malformed source. A
/// failed request is an error too unless the resolution is cached.
pub async fn resolve_index<T: Transport>(
    client: &ModrinthClient<T>,
    cache_path: &Path,
    mut index: Value,
) -> Result<Value> {
    let Some(servers) = index.get_mut("servers").and_then(Value::as_array_mut) else {
        return Ok(index);
    };
    let mut work: Vec<(usize, Vec<Vec<usize>>)> = Vec::new();
    for (i, server) in servers.iter_mut().enumerate() {
        let Some(Value::Array(modules)) = server.get_mut("modules") else {
            continue;
        };
        let mut paths = Vec::new();
        collect_sources(modules, &mut Vec::new(), &mut paths);
        if !paths.is_empty() {
            work.push((i, paths));
        }
    }
    if work.is_empty() {
        return Ok(index);
    }
    let mut cache = load_cache(cache_path);
    let mut dirty = false;
    for (i, paths) in work {
        let server = &mut servers[i];
        resolve_server(client, server, &paths, &mut cache, &mut dirty).await?;
    }
    if dirty && let Err(e) = save_cache(cache_path, &cache) {
        // The next run resolves again; not fatal.
        tracing::warn!("{e}");
    }
    Ok(index)
}

async fn resolve_server<T: Transport>(
    client: &ModrinthClient<T>,
    server: &mut Value,
    paths: &[Vec<usize>],
    cache: &mut CacheFile,
    dirty: &mut bool,
) -> Result<()> {
    let game_version = server
        .get("minecraftVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(Value::Array(modules)) = server.get_mut("modules") else {
        return Ok(());
    };
    let loader_of_server = server_loader(modules);
    let mut roots: Vec<(Resolved, Vec<Resolved>)> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();

    for path in paths {
        let module = module_at(modules, path);
        let label = module_label(&Value::Object(module.clone()));
        let module_type = module
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let src: ModrinthSource =
            serde_json::from_value(module.get("modrinth").cloned().unwrap_or(Value::Null))
                .map_err(|e| invalid(&label, e.to_string()))?;
        if module.get("artifact").is_some_and(|a| !a.is_null()) {
            return Err(invalid(
                &label,
                "a module has either `artifact` or `modrinth`",
            ));
        }
        if src.project.trim().is_empty() || src.version.trim().is_empty() {
            return Err(invalid(&label, "`project` and `version` are required"));
        }
        if let Some(pin) = &src.sha512
            && !is_hex(pin, 128)
        {
            return Err(invalid(&label, "`sha512` must be 128 hex digits"));
        }
        let dir = check_pack_target(&label, &module_type, &src)?;
        let loader = src
            .loader
            .clone()
            .or_else(|| type_loader(&module_type, loader_of_server))
            .ok_or_else(|| {
                invalid(
                    &label,
                    format!(
                        "type {module_type} does not support a Modrinth source \
                         (use FabricMod, ForgeMod, or File with a loader)"
                    ),
                )
            })?;
        let target = Target {
            game_version: game_version.clone(),
            loader,
        };
        let mut key = format!(
            "{}|{}|{}|{}",
            src.project.to_lowercase(),
            src.version,
            target.game_version,
            target.loader
        );
        if let Some(d) = dir {
            // A pack picks a different file (zip allowed) and has no deps.
            key.push_str(&format!("|{d}"));
        }
        let cached = cache
            .entries
            .get(&key)
            .filter(|r| r.root.is_sound(dir.is_some()) && r.deps.iter().all(|d| d.is_sound(false)))
            .cloned();
        let mut resolution = match cached {
            Some(r) => r,
            None => {
                let r = resolve_from_network(client, &label, &src, &target).await?;
                cache.entries.insert(key, r.clone());
                cache.version = 1;
                *dirty = true;
                r
            }
        };
        if let Some(pin) = &src.sha512
            && !pin.eq_ignore_ascii_case(&resolution.root.origin.sha512)
        {
            return Err(ModrinthError::PinMismatch {
                project: src.project.clone(),
                version: src.version.clone(),
                expected: pin.to_ascii_lowercase(),
                actual: resolution.root.origin.sha512.clone(),
            });
        }
        if !taken.insert(resolution.root.origin.project_id.clone()) {
            return Err(invalid(
                &label,
                format!(
                    "project {} is declared twice in one server",
                    resolution.root.origin.project_id
                ),
            ));
        }
        // Fill the module in place.
        let is_file = module_type == "File";
        let pack_path = dir.map(|d| {
            let name = src
                .save_as
                .as_deref()
                .unwrap_or(&resolution.root.origin.file_name);
            format!("{d}/{name}")
        });
        resolution.root.origin.dir = dir.map(str::to_owned);
        let given_id = module
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let id = if is_file {
            if !given_id.is_empty() {
                given_id
            } else if let Some(p) = &pack_path {
                p.clone()
            } else {
                format!("{FILE_DIR}/{}", resolution.root.origin.file_name)
            }
        } else if given_id.contains(':') {
            given_id
        } else {
            maven_id(&resolution.root.origin)
        };
        module.insert("id".into(), json!(id));
        if module
            .get("name")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            module.insert("name".into(), json!(resolution.root.origin.title));
        }
        let path = pack_path.or_else(|| {
            is_file.then(|| format!("{FILE_DIR}/{}", resolution.root.origin.file_name))
        });
        module.insert("artifact".into(), artifact_json(&resolution.root, path));
        module.insert(
            "modrinthResolved".into(),
            origin_json(&resolution.root.origin),
        );
        roots.push((resolution.root, resolution.deps));
    }

    // Dependencies: after all roots are known, so a dependency that the index
    // also names itself is not added twice.
    let mut existing: Vec<&Value> = Vec::new();
    walk(modules, &mut existing);
    let handwritten: Vec<&Value> = existing
        .into_iter()
        .filter(|m| m.get("modrinthResolved").is_none())
        .collect();
    let hand_ids: HashSet<String> = handwritten
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .filter_map(|id| crate::distribution::maven::get_maven_components(id, "jar").ok())
        .map(|c| c.versionless_identifier())
        .collect();
    let hand_urls: Vec<&str> = handwritten
        .iter()
        .filter_map(|m| m.pointer("/artifact/url").and_then(Value::as_str))
        .collect();
    let hand_paths: HashSet<&str> = handwritten
        .iter()
        .filter_map(|m| m.pointer("/artifact/path").and_then(Value::as_str))
        .collect();

    let mut extra: Vec<Value> = Vec::new();
    for (root, deps) in &roots {
        // Dependencies of a `File` module are files too.
        let in_mods_dir = root_is_file(modules, &root.origin.project_id);
        for dep in deps {
            let o = &dep.origin;
            let file_path = format!("{FILE_DIR}/{}", o.file_name);
            let already = taken.contains(&o.project_id)
                || hand_ids.contains(&versionless_id(&o.slug))
                || hand_urls
                    .iter()
                    .any(|u| u.starts_with(&format!("{CDN_PREFIX}data/{}/", o.project_id)))
                || (in_mods_dir && hand_paths.contains(file_path.as_str()));
            if already {
                continue;
            }
            taken.insert(o.project_id.clone());
            let kind = if in_mods_dir {
                "File"
            } else {
                root_type(modules, &root.origin.project_id)
            };
            let id = if in_mods_dir {
                file_path.clone()
            } else {
                maven_id(o)
            };
            extra.push(json!({
                "id": id,
                "name": o.title,
                "type": kind,
                "artifact": artifact_json(dep, in_mods_dir.then(|| file_path.clone())),
                "modrinth": {"project": o.project_id, "version": o.version_id},
                "modrinthResolved": origin_json(o),
            }));
        }
    }
    modules.extend(extra);
    Ok(())
}

/// The module (any depth) whose `modrinthResolved.projectId` is `project_id`.
fn find_root<'a>(modules: &'a [Value], project_id: &str) -> Option<&'a Value> {
    let mut all = Vec::new();
    walk(modules, &mut all);
    all.into_iter().find(|m| {
        m.pointer("/modrinthResolved/projectId")
            .and_then(Value::as_str)
            == Some(project_id)
    })
}

fn root_is_file(modules: &[Value], project_id: &str) -> bool {
    find_root(modules, project_id).and_then(|m| m.get("type").and_then(Value::as_str))
        == Some("File")
}

fn root_type<'a>(modules: &'a [Value], project_id: &str) -> &'a str {
    find_root(modules, project_id)
        .and_then(|m| m.get("type").and_then(Value::as_str))
        .unwrap_or("FabricMod")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::modrinth::fake::{FakeTransport, project_json, sha512, version_json};

    const SODIUM: &[u8] = b"sodium-bytes";
    const LIB: &[u8] = b"lib-bytes";
    const API: &[u8] = b"api-bytes";

    /// Sodium 0.6.0 requires Lib (project only, so the best version is used)
    /// and Api (pinned version id); Lib requires Sodium (a cycle) and Api.
    fn net() -> FakeTransport {
        let net = FakeTransport::default();
        let sodium = version_json(
            "vs1",
            "SODIUM1",
            "mc1.21-0.6.0",
            "sodium-0.6.0.jar",
            SODIUM,
            json!([
                {"project_id": "LIB1", "dependency_type": "required"},
                {"project_id": "API1", "version_id": "va1", "dependency_type": "required"},
                {"project_id": "OPT1", "dependency_type": "optional"},
                {"project_id": "EMB1", "dependency_type": "embedded"}
            ]),
        );
        let lib = version_json(
            "vl1",
            "LIB1",
            "2.0",
            "lib-2.0.jar",
            LIB,
            json!([
                {"project_id": "SODIUM1", "dependency_type": "required"},
                {"version_id": "va1", "dependency_type": "required"}
            ]),
        );
        let api = version_json("va1", "API1", "1.5", "api-1.5.jar", API, json!([]));
        net.route("/project/sodium/version/mc1.21-0.6.0", sodium.clone());
        net.route("/project/sodium/version/vs1", sodium);
        net.route(
            "/project/LIB1/version?loaders=%5B%22fabric%22%5D&game_versions=%5B%221.21%22%5D",
            json!([lib]),
        );
        net.route("/version/va1", api);
        net.route(
            "/project/SODIUM1",
            project_json("SODIUM1", "sodium", "Sodium"),
        );
        net.route("/project/LIB1", project_json("LIB1", "lib", "Lib"));
        net.route("/project/API1", project_json("API1", "api", "Api"));
        net
    }

    fn index(modules: Value) -> Value {
        json!({"version": "1", "servers": [{
            "id": "s", "address": "h", "minecraftVersion": "1.21", "modules": modules}]})
    }

    fn sodium_module() -> Value {
        json!({"id": "sodium", "type": "FabricMod",
               "modrinth": {"project": "sodium", "version": "mc1.21-0.6.0"}})
    }

    async fn run(net: &FakeTransport, dir: &Path, index: Value) -> Result<Value> {
        let client = ModrinthClient::new(net);
        resolve_index(&client, &dir.join(RESOLUTIONS_FILE), index).await
    }

    fn modules(v: &Value) -> &Vec<Value> {
        v["servers"][0]["modules"].as_array().unwrap()
    }

    #[tokio::test]
    async fn resolves_a_mod_and_its_required_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let net = net();
        let out = run(&net, tmp.path(), index(json!([sodium_module()])))
            .await
            .unwrap();
        let m = modules(&out);
        assert_eq!(m.len(), 3, "{out}");
        let root = &m[0];
        assert_eq!(root["id"], "maven.modrinth:sodium:mc1.21-0.6.0");
        assert_eq!(root["name"], "Sodium");
        assert_eq!(root["type"], "FabricMod");
        assert_eq!(root["artifact"]["SHA512"], sha512(SODIUM));
        assert_eq!(root["artifact"]["size"], SODIUM.len());
        assert_eq!(
            root["artifact"]["url"],
            "https://cdn.modrinth.com/data/SODIUM1/versions/vs1/sodium-0.6.0.jar"
        );
        assert_eq!(root["modrinthResolved"]["projectId"], "SODIUM1");
        assert_eq!(root["modrinthResolved"]["dependency"], false);
        // The required dependencies, once each, optional and embedded left out.
        assert_eq!(m[1]["id"], "maven.modrinth:lib:2.0");
        assert_eq!(m[2]["id"], "maven.modrinth:api:1.5");
        assert_eq!(m[1]["modrinthResolved"]["dependency"], true);
        assert_eq!(
            m[1]["modrinthResolved"]["requires"],
            json!(["SODIUM1", "API1"])
        );
        assert_eq!(
            root["modrinthResolved"]["requires"],
            json!(["LIB1", "API1"])
        );
        assert_eq!(m[2]["type"], "FabricMod");

        // The result parses and the model sees the origin.
        let d = crate::distribution::Distribution::from_value(
            out,
            Path::new("/common"),
            Path::new("/inst"),
        )
        .unwrap();
        let server = &d.servers[0];
        assert_eq!(
            server.modules[0].path,
            PathBuf::from(
                "/common/mods/fabric/maven/modrinth/sodium/mc1.21-0.6.0/sodium-mc1.21-0.6.0.jar"
            )
        );
        assert_eq!(
            server.modules[0].artifact.strongest_hash().unwrap().1,
            sha512(SODIUM)
        );
        let managed = server.modrinth_mods();
        assert_eq!(managed.len(), 3);
        assert!(managed.iter().all(|m| m.server && !m.in_mods_dir));
        assert!(!managed[0].dependency && managed[1].dependency);
    }

    #[tokio::test]
    async fn dedupes_against_the_index_and_between_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let net = net();
        let handwritten_lib = json!({"id": "maven.modrinth:lib:9", "type": "FabricMod",
            "artifact": {"size": 1, "url": "http://x/lib.jar"}});
        let out = run(
            &net,
            tmp.path(),
            index(json!([sodium_module(), handwritten_lib])),
        )
        .await
        .unwrap();
        let ids: Vec<&str> = modules(&out)
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        // Lib is in the index already; Api is still added, once.
        assert_eq!(
            ids,
            [
                "maven.modrinth:sodium:mc1.21-0.6.0",
                "maven.modrinth:lib:9",
                "maven.modrinth:api:1.5"
            ]
        );

        // A dependency that the index names itself as a source is not repeated.
        let api = json!({"id": "x", "type": "FabricMod",
            "modrinth": {"project": "API1", "version": "va1"}});
        net.route(
            "/project/API1/version/va1",
            version_json("va1", "API1", "1.5", "api-1.5.jar", API, json!([])),
        );
        let out = run(&net, tmp.path(), index(json!([sodium_module(), api])))
            .await
            .unwrap();
        let count = modules(&out)
            .iter()
            .filter(|m| m["modrinthResolved"]["projectId"] == "API1")
            .count();
        assert_eq!(count, 1);

        // Two roots of one project are an error.
        let err = run(
            &net,
            tmp.path(),
            index(json!([sodium_module(), sodium_module()])),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("declared twice"), "{err}");
    }

    #[tokio::test]
    async fn pin_must_match_and_applies_to_cached_resolutions_too() {
        let tmp = tempfile::tempdir().unwrap();
        let net = net();
        let mut module = sodium_module();
        module["modrinth"]["sha512"] = json!(sha512(SODIUM).to_uppercase());
        run(&net, tmp.path(), index(json!([module.clone()])))
            .await
            .unwrap();

        module["modrinth"]["sha512"] = json!("ab".repeat(64));
        for _ in 0..2 {
            // Second round is served from the cache: still an error.
            let err = run(&net, tmp.path(), index(json!([module.clone()])))
                .await
                .unwrap_err();
            assert!(matches!(err, ModrinthError::PinMismatch { .. }), "{err}");
        }
        module["modrinth"]["sha512"] = json!("zz");
        let err = run(&net, tmp.path(), index(json!([module])))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("128 hex"), "{err}");
    }

    #[tokio::test]
    async fn cache_makes_it_work_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let first = run(&net(), tmp.path(), index(json!([sodium_module()])))
            .await
            .unwrap();
        assert!(tmp.path().join(RESOLUTIONS_FILE).exists());

        let offline = FakeTransport::default();
        let second = run(&offline, tmp.path(), index(json!([sodium_module()])))
            .await
            .unwrap();
        assert_eq!(offline.requests(), 0);
        assert_eq!(first, second);

        // Another version is not cached: offline it is an error.
        let mut other = sodium_module();
        other["modrinth"]["version"] = json!("other");
        assert!(
            run(&offline, tmp.path(), index(json!([other])))
                .await
                .is_err()
        );

        // A damaged cache entry is not trusted.
        let path = tmp.path().join(RESOLUTIONS_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("cdn.modrinth.com", "evil.example")).unwrap();
        assert!(
            run(&offline, tmp.path(), index(json!([sodium_module()])))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn rejects_bad_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let net = net();
        let cases = [
            (
                json!({"id": "a", "type": "Library", "modrinth": {"project": "sodium", "version": "1"}}),
                "does not support",
            ),
            (
                json!({"id": "a", "type": "FabricMod", "modrinth": {"project": "sodium"}}),
                "version",
            ),
            (
                json!({"id": "a", "type": "FabricMod", "modrinth": "sodium"}),
                "invalid",
            ),
            (
                json!({"id": "a", "type": "FabricMod", "artifact": {"size": 1, "url": "u"},
                       "modrinth": {"project": "sodium", "version": "1"}}),
                "either",
            ),
            (
                json!({"id": "a", "type": "FabricMod", "modrinth": {"project": "sodium", "version": "nope"}}),
                "not found",
            ),
        ];
        for (module, needle) in cases {
            let err = run(&net, tmp.path(), index(json!([module])))
                .await
                .unwrap_err();
            assert!(err.to_string().contains(needle), "{err}");
        }
    }

    #[tokio::test]
    async fn refuses_files_outside_the_modrinth_cdn() {
        let tmp = tempfile::tempdir().unwrap();
        let net = FakeTransport::default();
        let mut v = version_json("v", "P", "1", "p.jar", b"p", json!([]));
        v["files"][1]["url"] = json!("https://evil.example/p.jar");
        net.route("/project/p/version/1", v);
        net.route("/project/P", project_json("P", "p", "P"));
        let module =
            json!({"id": "p", "type": "FabricMod", "modrinth": {"project": "p", "version": "1"}});
        let err = run(&net, tmp.path(), index(json!([module])))
            .await
            .unwrap_err();
        assert!(matches!(err, ModrinthError::UntrustedUrl(_)), "{err}");
    }

    #[tokio::test]
    async fn file_modules_land_in_the_mods_folder_and_index_stays_untouched_without_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let net = net();
        let module = json!({"id": "sodium", "type": "File", "required": {"value": false},
            "modrinth": {"project": "sodium", "version": "vs1", "loader": "fabric"}});
        let out = run(&net, tmp.path(), index(json!([module]))).await.unwrap();
        let m = modules(&out);
        assert_eq!(m[0]["id"], "sodium");
        assert_eq!(m[0]["artifact"]["path"], "mods/sodium-0.6.0.jar");
        assert_eq!(m[0]["required"], json!({"value": false}));
        assert_eq!(m[1]["type"], "File");
        assert_eq!(m[1]["artifact"]["path"], "mods/lib-2.0.jar");
        let d = crate::distribution::Distribution::from_value(
            out,
            Path::new("/common"),
            Path::new("/inst"),
        )
        .unwrap();
        assert_eq!(
            d.servers[0].modules[0].path,
            PathBuf::from("/inst/s/mods/sodium-0.6.0.jar")
        );
        assert!(d.servers[0].modrinth_mods().iter().all(|m| m.in_mods_dir));

        // No sources: untouched, no cache file, no requests.
        let tmp2 = tempfile::tempdir().unwrap();
        let plain =
            index(json!([{"id": "a:b:1", "type": "Library", "artifact": {"size": 1, "url": "u"}}]));
        let quiet = FakeTransport::default();
        assert_eq!(
            run(&quiet, tmp2.path(), plain.clone()).await.unwrap(),
            plain
        );
        assert_eq!(quiet.requests(), 0);
        assert!(!tmp2.path().join(RESOLUTIONS_FILE).exists());
    }

    #[tokio::test]
    async fn forged_origin_in_the_index_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let module = json!({"id": "a:b:1", "type": "Library", "artifact": {"size": 1, "url": "u"},
            "modrinthResolved": {"projectId": "x", "versionId": "y", "slug": "", "title": "",
                "versionNumber": "", "fileName": "f.jar", "sha512": "", "size": 0}});
        let out = run(
            &FakeTransport::default(),
            tmp.path(),
            index(json!([module.clone()])),
        )
        .await
        .unwrap();
        // Without a source nothing is resolved, and the forged origin is gone.
        assert!(modules(&out)[0].get("modrinthResolved").is_none());
        let with_source = index(json!([module, sodium_module()]));
        let out = run(&net(), tmp.path(), with_source).await.unwrap();
        assert!(modules(&out)[0].get("modrinthResolved").is_none());
    }

    const PACK: &[u8] = b"pack-bytes";

    fn pack_net() -> FakeTransport {
        let net = net();
        let mut v = version_json(
            "vp1",
            "PACK1",
            "r5.10.1",
            "Pack_r5.10.1.zip",
            PACK,
            json!([{"project_id": "SODIUM1", "dependency_type": "required"}]),
        );
        v["loaders"] = json!(["iris"]);
        net.route("/project/pack/version/vp1", v);
        net.route("/project/PACK1", project_json("PACK1", "pack", "Pack"));
        net
    }

    fn pack_module(extra: Value) -> Value {
        let mut m = json!({"type": "File", "name": "Pack",
            "modrinth": {"project": "pack", "version": "vp1", "loader": "iris"}});
        for (k, v) in extra.as_object().unwrap() {
            m["modrinth"][k] = v.clone();
        }
        m
    }

    #[tokio::test]
    async fn shader_pack_goes_to_its_folder_without_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let net = pack_net();
        let module = pack_module(json!({"dir": "shaderpacks", "saveAs": "Pack.zip"}));
        let out = run(&net, tmp.path(), index(json!([module.clone()])))
            .await
            .unwrap();
        let m = modules(&out);
        // No dependency expansion (Sodium would be a second module).
        assert_eq!(m.len(), 1, "{out}");
        assert_eq!(m[0]["artifact"]["path"], "shaderpacks/Pack.zip");
        assert_eq!(m[0]["id"], "shaderpacks/Pack.zip");
        assert_eq!(m[0]["artifact"]["SHA512"], sha512(PACK));
        assert_eq!(m[0]["modrinthResolved"]["dir"], "shaderpacks");
        assert_eq!(m[0]["modrinthResolved"]["requires"], json!([]));
        let d = crate::distribution::Distribution::from_value(
            out,
            Path::new("/common"),
            Path::new("/inst"),
        )
        .unwrap();
        assert_eq!(
            d.servers[0].modules[0].path,
            PathBuf::from("/inst/s/shaderpacks/Pack.zip")
        );
        // Not a mod: the registry sync gets nothing.
        assert!(d.servers[0].modrinth_mods().is_empty());

        // Without `saveAs` the Modrinth file name is kept; the cache serves
        // the second run with no request.
        let module = pack_module(json!({"dir": "resourcepacks"}));
        let out = run(&net, tmp.path(), index(json!([module.clone()])))
            .await
            .unwrap();
        assert_eq!(
            modules(&out)[0]["artifact"]["path"],
            "resourcepacks/Pack_r5.10.1.zip"
        );
        let before = net.requests();
        run(&net, tmp.path(), index(json!([module]))).await.unwrap();
        assert_eq!(net.requests(), before);
    }

    #[tokio::test]
    async fn pack_target_is_validated() {
        let tmp = tempfile::tempdir().unwrap();
        let net = pack_net();
        for (module, what) in [
            (pack_module(json!({"dir": "mods"})), "dir"),
            (pack_module(json!({"dir": "../x"})), "dir"),
            (pack_module(json!({"saveAs": "Pack.zip"})), "saveAs"),
            (
                pack_module(json!({"dir": "shaderpacks", "saveAs": "../Pack.zip"})),
                "saveAs",
            ),
            (
                pack_module(json!({"dir": "shaderpacks", "saveAs": "Pack.txt"})),
                "saveAs",
            ),
            (
                json!({"type": "FabricMod", "modrinth":
                    {"project": "pack", "version": "vp1", "dir": "shaderpacks"}}),
                "File",
            ),
            (
                json!({"type": "ForgeMod", "modrinth":
                    {"project": "pack", "version": "vp1", "dir": "shaderpacks"}}),
                "File",
            ),
        ] {
            let err = run(&net, tmp.path(), index(json!([module])))
                .await
                .unwrap_err();
            assert!(
                matches!(&err, ModrinthError::InvalidSource { message, .. } if message.contains(what)),
                "{err}"
            );
        }
        // A zip without `dir` is still refused: mods are jars.
        let mut v = version_json("vp2", "PACK1", "2", "Pack2.zip", PACK, json!([]));
        v["loaders"] = json!(["iris"]);
        net.route("/project/pack/version/vp2", v);
        let mut module = pack_module(json!({}));
        module["modrinth"]["version"] = json!("vp2");
        let err = run(&net, tmp.path(), index(json!([module])))
            .await
            .unwrap_err();
        assert!(matches!(err, ModrinthError::NoJarFile { .. }), "{err}");
    }

    #[tokio::test]
    async fn pack_pin_is_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let net = pack_net();
        let module = pack_module(json!({"dir": "shaderpacks", "sha512": "1".repeat(128)}));
        let err = run(&net, tmp.path(), index(json!([module])))
            .await
            .unwrap_err();
        assert!(matches!(err, ModrinthError::PinMismatch { .. }), "{err}");
    }
}
