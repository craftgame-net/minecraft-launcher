//! Distribution index model.
//!
//! Raw structs mirror the JSON; [`Distribution`], [`Server`] and [`Module`]
//! are the parsed model with computed paths and identifiers.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::background::BackgroundEntry;

use super::maven::{self, MavenComponents};
use super::platform::{current_arch, current_platform, mc_version_at_least};
use crate::download::HashAlgo;
use crate::modrinth::ModrinthOrigin;

/// Error while building the parsed model.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ModelError(pub String);

/// Deserializes `T`, or `None` when the value is missing, null or of
/// another type. No error is raised.
fn lenient<'de, D, T>(de: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(de)?;
    Ok(serde_json::from_value(value).ok())
}

fn lenient_string<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    Ok(lenient::<D, String>(de)?.unwrap_or_default())
}

fn background_list<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<BackgroundEntry>, D::Error> {
    Ok(crate::background::parse_list(&Value::deserialize(de)?))
}

fn lenient_u64<'de, D: Deserializer<'de>>(de: D) -> Result<u64, D::Error> {
    let value = Value::deserialize(de)?;
    Ok(value
        .as_f64()
        .filter(|v| *v >= 0.0)
        .map(|v| v as u64)
        .unwrap_or(0))
}

/// Truthiness of any JSON value (non-empty, non-zero, non-null).
fn truthy<'de, D: Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    Ok(match Value::deserialize(de)? {
        Value::Null => false,
        Value::Bool(b) => b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    })
}

/// Module type (`Type` enum). Unknown strings are kept and treated like `File`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModuleType {
    Library,
    ForgeHosted,
    Forge,
    Fabric,
    LiteLoader,
    ForgeMod,
    FabricMod,
    LiteMod,
    File,
    VersionManifest,
    Unknown(String),
}

impl ModuleType {
    pub fn parse(s: &str) -> Self {
        match s {
            "Library" => Self::Library,
            "ForgeHosted" => Self::ForgeHosted,
            "Forge" => Self::Forge,
            "Fabric" => Self::Fabric,
            "LiteLoader" => Self::LiteLoader,
            "ForgeMod" => Self::ForgeMod,
            "FabricMod" => Self::FabricMod,
            "LiteMod" => Self::LiteMod,
            "File" => Self::File,
            "VersionManifest" => Self::VersionManifest,
            other => Self::Unknown(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Library => "Library",
            Self::ForgeHosted => "ForgeHosted",
            Self::Forge => "Forge",
            Self::Fabric => "Fabric",
            Self::LiteLoader => "LiteLoader",
            Self::ForgeMod => "ForgeMod",
            Self::FabricMod => "FabricMod",
            Self::LiteMod => "LiteMod",
            Self::File => "File",
            Self::VersionManifest => "VersionManifest",
            Self::Unknown(s) => s,
        }
    }

    /// `ForgeMod`, `LiteMod`, `LiteLoader` and `FabricMod`: the types with
    /// user toggles in mod configurations.
    pub fn is_mod_type(&self) -> bool {
        matches!(
            self,
            Self::ForgeMod | Self::LiteMod | Self::LiteLoader | Self::FabricMod
        )
    }
}

impl fmt::Display for ModuleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ModuleType {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&lenient_string(de)?))
    }
}

impl Serialize for ModuleType {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// JDK vendor (`JdkDistribution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum JdkDistribution {
    Temurin,
    Corretto,
}

impl JdkDistribution {
    /// `CORRETTO` on macOS, `TEMURIN` elsewhere.
    pub fn default_for(platform: &str) -> Self {
        if platform == "darwin" {
            Self::Corretto
        } else {
            Self::Temurin
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Temurin => "TEMURIN",
            Self::Corretto => "CORRETTO",
        }
    }
}

/// Global Discord RPC settings of the index.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DistroDiscord {
    #[serde(default, deserialize_with = "lenient")]
    pub client_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub small_image_key: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub small_image_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub waiting_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub state_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub loading_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub joining_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub joined_text: Option<String>,
}

/// Server-level Discord RPC settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDiscord {
    #[serde(default, deserialize_with = "lenient")]
    pub short_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub large_image_key: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub large_image_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub waiting_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub state_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub loading_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub joining_text: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub joined_text: Option<String>,
}

/// One entry of `javaOptions.platformOptions`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaPlatformOptions {
    #[serde(default, deserialize_with = "lenient")]
    pub platform: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub architecture: Option<String>,
    /// Unknown vendor strings read as `None`.
    #[serde(default, deserialize_with = "lenient")]
    pub distribution: Option<JdkDistribution>,
    #[serde(default, deserialize_with = "lenient")]
    pub supported: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub suggested_major: Option<u32>,
}

/// RAM hints in MB.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct JavaRamOptions {
    #[serde(default, deserialize_with = "lenient")]
    pub recommended: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    pub minimum: Option<u64>,
}

/// Server `javaOptions`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaOptions {
    #[serde(default, deserialize_with = "lenient")]
    pub distribution: Option<JdkDistribution>,
    #[serde(default, deserialize_with = "lenient")]
    pub supported: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub suggested_major: Option<u32>,
    #[serde(default, deserialize_with = "lenient")]
    pub platform_options: Option<Vec<JavaPlatformOptions>>,
    #[serde(default, deserialize_with = "lenient")]
    pub ram: Option<JavaRamOptions>,
}

/// Java requirements after platform overrides and defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveJavaOptions {
    /// Semver range, e.g. `>=21.x`.
    pub supported: String,
    pub distribution: JdkDistribution,
    pub suggested_major: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct RawRequired {
    #[serde(default, deserialize_with = "lenient")]
    pub value: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub def: Option<bool>,
}

/// Module artifact.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Artifact {
    #[serde(default, deserialize_with = "lenient_u64")]
    pub size: u64,
    /// Lower-case hex MD5. Without it the file is only checked for existence.
    #[serde(default, rename = "MD5", alias = "md5", deserialize_with = "lenient")]
    pub md5: Option<String>,
    /// Lower-case hex SHA-1 (`SHA1`, 40 digits). Checked like MD5, but a
    /// malformed value is a model error.
    #[serde(default, rename = "SHA1", alias = "sha1", deserialize_with = "lenient")]
    pub sha1: Option<String>,
    /// Hex SHA-256 (`SHA256`, 64 digits). A mismatch after download is an
    /// error, not a warning.
    #[serde(
        default,
        rename = "SHA256",
        alias = "sha256",
        deserialize_with = "lenient"
    )]
    pub sha256: Option<String>,
    /// Hex SHA-512 (`SHA512`, 128 digits). Same rules as `SHA256`.
    #[serde(
        default,
        rename = "SHA512",
        alias = "sha512",
        deserialize_with = "lenient"
    )]
    pub sha512: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub url: String,
    /// Relative path that overrides the Maven path.
    #[serde(default, deserialize_with = "lenient")]
    pub path: Option<String>,
}

impl Artifact {
    /// The strongest declared hash: SHA-512, SHA-256, SHA-1, then MD5.
    /// Only this one is checked; the others are informative.
    pub fn strongest_hash(&self) -> Option<(HashAlgo, &str)> {
        [
            (HashAlgo::Sha512, &self.sha512),
            (HashAlgo::Sha256, &self.sha256),
            (HashAlgo::Sha1, &self.sha1),
            (HashAlgo::Md5, &self.md5),
        ]
        .into_iter()
        .find_map(|(algo, hash)| hash.as_deref().map(|h| (algo, h)))
    }

    /// The new hash fields must be hex of the right length. (MD5 stays
    /// unchecked for compatibility: a bad value only causes a re-download.)
    fn check_hashes(&self) -> Result<(), HashAlgo> {
        for (algo, hash) in [
            (HashAlgo::Sha1, &self.sha1),
            (HashAlgo::Sha256, &self.sha256),
            (HashAlgo::Sha512, &self.sha512),
        ] {
            if let Some(h) = hash
                && (h.len() != algo.hex_len() || !h.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(algo);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawModule {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub name: String,
    #[serde(rename = "type", default)]
    pub module_type: ModuleType,
    #[serde(default, deserialize_with = "lenient")]
    pub classpath: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub required: Option<RawRequired>,
    #[serde(default, deserialize_with = "lenient")]
    pub artifact: Option<Artifact>,
    #[serde(default, deserialize_with = "lenient")]
    pub sub_modules: Option<Vec<RawModule>>,
    /// Declared Modrinth source (see [`crate::modrinth::source`]). A module
    /// that has it must be resolved before parsing.
    #[serde(default, deserialize_with = "lenient")]
    pub modrinth: Option<Value>,
    /// Written by the resolver: where the artifact came from.
    #[serde(default, deserialize_with = "lenient")]
    pub modrinth_resolved: Option<ModrinthOrigin>,
}

impl Default for ModuleType {
    /// A missing `type`, handled like `File`.
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawServer {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub name: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub description: String,
    #[serde(default, deserialize_with = "lenient")]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub version: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub address: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub minecraft_version: String,
    #[serde(default, deserialize_with = "truthy")]
    pub main_server: bool,
    #[serde(default, deserialize_with = "truthy")]
    pub autoconnect: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub java_options: Option<JavaOptions>,
    #[serde(default, deserialize_with = "lenient")]
    pub discord: Option<ServerDiscord>,
    /// Own backgrounds; when not empty they replace the global list.
    #[serde(default, deserialize_with = "background_list")]
    pub backgrounds: Vec<BackgroundEntry>,
    pub modules: Vec<RawModule>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RawDistribution {
    #[serde(default, deserialize_with = "lenient")]
    pub version: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub rss: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub discord: Option<DistroDiscord>,
    #[serde(default, deserialize_with = "background_list")]
    pub backgrounds: Vec<BackgroundEntry>,
    pub servers: Vec<RawServer>,
}

/// `required` with defaults applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Required {
    /// `false` makes the module optional.
    pub value: bool,
    /// Default enabled state of an optional module.
    pub def: bool,
}

impl Required {
    pub fn is_optional(&self) -> bool {
        !self.value
    }
}

impl Default for Required {
    fn default() -> Self {
        Self {
            value: true,
            def: true,
        }
    }
}

/// Parsed module with its local path.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub id: String,
    pub name: String,
    pub module_type: ModuleType,
    /// Raw `classpath` flag; see [`Module::classpath`].
    pub classpath: Option<bool>,
    pub required: Required,
    pub artifact: Artifact,
    /// `None` for `VersionManifest` and for `File` modules with a path.
    pub maven: Option<MavenComponents>,
    /// Absolute local path of the artifact.
    pub path: PathBuf,
    pub sub_modules: Vec<Module>,
    /// Set for modules that came from a Modrinth source (the declared
    /// module and the dependencies added for it).
    pub modrinth: Option<ModrinthOrigin>,
}

impl Module {
    /// `classpath ?? true` (only meaningful for `Library`).
    pub fn classpath(&self) -> bool {
        self.classpath.unwrap_or(true)
    }

    /// `group:artifact:version[:classifier]@ext`.
    pub fn maven_identifier(&self) -> Option<String> {
        self.maven.as_ref().map(MavenComponents::identifier)
    }

    /// `group:artifact:version[:classifier]`.
    pub fn extensionless_identifier(&self) -> Option<String> {
        self.maven
            .as_ref()
            .map(MavenComponents::extensionless_identifier)
    }

    /// `group:artifact[:classifier]`: the key in mod configurations.
    pub fn versionless_identifier(&self) -> Option<String> {
        self.maven
            .as_ref()
            .map(MavenComponents::versionless_identifier)
    }

    pub fn has_sub_modules(&self) -> bool {
        !self.sub_modules.is_empty()
    }

    /// The module and all its submodules, depth-first pre-order.
    pub fn walk(&self) -> Vec<&Module> {
        let mut out = vec![self];
        for sub in &self.sub_modules {
            out.extend(sub.walk());
        }
        out
    }
}

/// Parsed server.
#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub version: String,
    /// Raw `"host"` or `"host:port"`.
    pub address: String,
    pub minecraft_version: String,
    /// Normalized: only the main server has it set.
    pub main_server: bool,
    pub autoconnect: bool,
    pub java_options: Option<JavaOptions>,
    pub discord: Option<ServerDiscord>,
    pub backgrounds: Vec<BackgroundEntry>,
    pub hostname: String,
    pub port: u16,
    pub effective_java_options: EffectiveJavaOptions,
    pub modules: Vec<Module>,
}

impl Server {
    /// Effective Java options for an explicit platform and architecture.
    pub fn effective_java_options_for(&self, platform: &str, arch: &str) -> EffectiveJavaOptions {
        effective_java_options(
            self.java_options.as_ref(),
            &self.minecraft_version,
            platform,
            arch,
        )
    }

    /// All modules, depth-first pre-order.
    pub fn all_modules(&self) -> Vec<&Module> {
        self.modules.iter().flat_map(Module::walk).collect()
    }

    /// The Modrinth mods the server requires, as registry entries
    /// (`server = true`). Empty when the index declares none.
    pub fn modrinth_mods(&self) -> Vec<crate::modrinth::ManagedMod> {
        self.all_modules()
            .into_iter()
            .filter_map(|m| {
                let in_mods_dir = m.module_type == ModuleType::File;
                // Shader and resource packs are not mods: not registered.
                m.modrinth
                    .as_ref()
                    .filter(|o| o.dir.is_none())
                    .map(|o| o.to_managed(in_mods_dir))
            })
            .collect()
    }
}

/// Parsed distribution index.
#[derive(Debug, Clone, PartialEq)]
pub struct Distribution {
    /// The JSON as received, unknown fields included.
    pub raw: Value,
    pub version: Option<String>,
    pub rss: Option<String>,
    pub discord: Option<DistroDiscord>,
    pub backgrounds: Vec<BackgroundEntry>,
    pub servers: Vec<Server>,
    pub main_server_index: usize,
}

impl Distribution {
    /// Parses a raw index; module paths are computed from the directories.
    pub fn from_value(
        raw: Value,
        common_dir: &Path,
        instance_dir: &Path,
    ) -> Result<Self, ModelError> {
        let parsed: RawDistribution = serde_json::from_value(raw.clone())
            .map_err(|e| ModelError(format!("Malformed distribution index: {e}")))?;
        let mut servers = parsed
            .servers
            .into_iter()
            .map(|s| Server::parse(s, common_dir, instance_dir))
            .collect::<Result<Vec<_>, _>>()?;
        let main_server_index = resolve_main_server(&mut servers);
        Ok(Self {
            raw,
            version: parsed.version,
            rss: parsed.rss,
            discord: parsed.discord,
            backgrounds: parsed.backgrounds,
            servers,
            main_server_index,
        })
    }

    pub fn main_server(&self) -> Option<&Server> {
        self.servers.get(self.main_server_index)
    }

    pub fn server_by_id(&self, id: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// Backgrounds of a server: its own list when not empty, else the
    /// global one.
    pub fn backgrounds_for(&self, server_id: &str) -> &[BackgroundEntry] {
        let own = self
            .server_by_id(server_id)
            .map_or(&[][..], |s| s.backgrounds.as_slice());
        crate::background::effective(&self.backgrounds, own)
    }

    /// Every background of the index (global and all servers), deduplicated.
    pub fn all_backgrounds(&self) -> Vec<BackgroundEntry> {
        crate::background::union(
            std::iter::once(self.backgrounds.as_slice())
                .chain(self.servers.iter().map(|s| s.backgrounds.as_slice())),
        )
    }
}

fn resolve_main_server(servers: &mut [Server]) -> usize {
    if servers.is_empty() {
        tracing::warn!("Distribution has no servers!");
        return 0;
    }
    match servers.iter().position(|s| s.main_server) {
        Some(index) => {
            for s in &mut servers[index + 1..] {
                s.main_server = false;
            }
            index
        }
        None => {
            servers[0].main_server = true;
            0
        }
    }
}

/// Parses an integer that fits a port number.
fn parse_port(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.is_empty() {
        return Some(0);
    }
    let v: f64 = s.parse().ok()?;
    (v.is_finite() && v.fract() == 0.0 && (0.0..=65535.0).contains(&v)).then_some(v as u16)
}

/// Splits `host[:port]`. `host:` gives port 0.
/// Ports above 65535 are rejected.
fn parse_address(id: &str, address: &str) -> Result<(String, u16), ModelError> {
    let mut pieces = address.split(':');
    let host = pieces.next().unwrap_or_default().to_owned();
    match pieces.next() {
        None => Ok((host, 25565)),
        Some(port) => parse_port(port).map(|p| (host, p)).ok_or_else(|| {
            ModelError(format!(
                "Malformed server address for {id}. Port must be an integer!"
            ))
        }),
    }
}

/// The server default Java configuration plus platform overrides.
///
/// An option for another architecture still counts as the
/// platform option, and a matching option replaces all three fields,
/// including the ones it leaves undefined.
pub fn effective_java_options(
    options: Option<&JavaOptions>,
    minecraft_version: &str,
    platform: &str,
    arch: &str,
) -> EffectiveJavaOptions {
    type Opt = (Option<JdkDistribution>, Option<String>, Option<u32>);
    let server: Opt = options
        .map(|o| (o.distribution, o.supported.clone(), o.suggested_major))
        .unwrap_or_default();
    let mut platform_opt: Option<Opt> = None;
    let mut arch_opt: Option<Opt> = None;
    for p in options
        .and_then(|o| o.platform_options.as_deref())
        .unwrap_or_default()
    {
        if p.platform.as_deref() != Some(platform) {
            continue;
        }
        let opt = (p.distribution, p.supported.clone(), p.suggested_major);
        if p.architecture.as_deref() == Some(arch) {
            arch_opt = Some(opt);
        } else {
            platform_opt = Some(opt);
        }
    }
    let (distribution, supported, suggested_major) = arch_opt.or(platform_opt).unwrap_or(server);

    let (def_supported, def_major) = if mc_version_at_least("1.20.5", minecraft_version) {
        (">=21.x", 21)
    } else if mc_version_at_least("1.17", minecraft_version) {
        (">=17.x", 17)
    } else {
        ("8.x", 8)
    };
    EffectiveJavaOptions {
        supported: supported.unwrap_or_else(|| def_supported.to_owned()),
        distribution: distribution.unwrap_or_else(|| JdkDistribution::default_for(platform)),
        suggested_major: suggested_major.unwrap_or(def_major),
    }
}

impl Server {
    fn parse(raw: RawServer, common_dir: &Path, instance_dir: &Path) -> Result<Self, ModelError> {
        let (hostname, port) = parse_address(&raw.id, &raw.address)?;
        let effective_java_options = effective_java_options(
            raw.java_options.as_ref(),
            &raw.minecraft_version,
            current_platform(),
            current_arch(),
        );
        let ctx = ModuleContext {
            common_dir,
            instance_dir,
            server_id: &raw.id,
        };
        let modules = raw
            .modules
            .into_iter()
            .map(|m| ctx.parse(m))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            id: raw.id,
            name: raw.name,
            description: raw.description,
            icon: raw.icon,
            version: raw.version,
            address: raw.address,
            minecraft_version: raw.minecraft_version,
            main_server: raw.main_server,
            autoconnect: raw.autoconnect,
            java_options: raw.java_options,
            discord: raw.discord,
            backgrounds: raw.backgrounds,
            hostname,
            port,
            effective_java_options,
            modules,
        })
    }
}

/// Joins `rel` to `base` like a path join (normalizing `.` and `..`),
/// but returns `None` when the result would leave `base`.
///
/// `artifact.path`, ids and hashes come
/// from remote JSON. Paths that stay inside `base` resolve normally.
pub fn join_within(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(p) => parts.push(p),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Prefix(_) => return None,
        }
    }
    let mut out = base.to_path_buf();
    out.extend(parts);
    Some(out)
}

struct ModuleContext<'a> {
    common_dir: &'a Path,
    instance_dir: &'a Path,
    server_id: &'a str,
}

impl ModuleContext<'_> {
    fn parse(&self, raw: RawModule) -> Result<Module, ModelError> {
        if raw.modrinth.as_ref().is_some_and(|v| !v.is_null()) && raw.modrinth_resolved.is_none() {
            return Err(ModelError(format!(
                "Module {} ({}) declares a Modrinth source that was not resolved!",
                raw.name, raw.id
            )));
        }
        let artifact = raw.artifact.unwrap_or_default();
        if let Err(algo) = artifact.check_hashes() {
            return Err(ModelError(format!(
                "Module {} ({}) has an invalid {} hash!",
                raw.name,
                raw.id,
                algo.as_str().to_uppercase()
            )));
        }
        let module_type = raw.module_type;
        let maven = resolve_maven(&raw.id, &raw.name, &module_type, &artifact)?;
        let required = raw
            .required
            .map(|r| Required {
                value: r.value.unwrap_or(true),
                def: r.def.unwrap_or(true),
            })
            .unwrap_or_default();
        let path = self.local_path(&raw.id, &module_type, &artifact, maven.as_ref())?;
        let sub_modules = raw
            .sub_modules
            .unwrap_or_default()
            .into_iter()
            .map(|m| self.parse(m))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Module {
            id: raw.id,
            name: raw.name,
            module_type,
            classpath: raw.classpath,
            required,
            artifact,
            maven,
            path,
            sub_modules,
            modrinth: raw.modrinth_resolved,
        })
    }

    fn local_path(
        &self,
        id: &str,
        module_type: &ModuleType,
        artifact: &Artifact,
        maven: Option<&MavenComponents>,
    ) -> Result<PathBuf, ModelError> {
        let escape = || {
            ModelError(format!(
                "Module {id} has a path outside its base directory!"
            ))
        };
        if *module_type == ModuleType::VersionManifest {
            let base = self.common_dir.join("versions");
            return join_within(&base, &format!("{id}/{id}.json")).ok_or_else(escape);
        }
        let rel = match (&artifact.path, maven) {
            (Some(p), _) => p.clone(),
            (None, Some(m)) => m.as_path(),
            (None, None) => unreachable!("resolve_maven guarantees a path or maven id"),
        };
        let base = match module_type {
            ModuleType::Library
            | ModuleType::Forge
            | ModuleType::ForgeHosted
            | ModuleType::Fabric
            | ModuleType::LiteLoader => self.common_dir.join("libraries"),
            ModuleType::ForgeMod | ModuleType::LiteMod => self.common_dir.join("modstore"),
            ModuleType::FabricMod => self.common_dir.join("mods").join("fabric"),
            _ => self.instance_dir.join(self.server_id),
        };
        join_within(&base, &rel).ok_or_else(escape)
    }
}

fn resolve_maven(
    id: &str,
    name: &str,
    module_type: &ModuleType,
    artifact: &Artifact,
) -> Result<Option<MavenComponents>, ModelError> {
    if (*module_type == ModuleType::File && artifact.path.is_some())
        || *module_type == ModuleType::VersionManifest
    {
        return Ok(None);
    }
    if !maven::is_maven_identifier(id) {
        let what = if *module_type == ModuleType::File {
            "must either declare an artifact path or have a valid maven identifier!"
        } else {
            "must have a valid maven identifier!"
        };
        return Err(ModelError(format!(
            "Module {name} ({id}) of type {module_type} {what}"
        )));
    }
    maven::get_maven_components(id, "jar")
        .map(Some)
        .map_err(|_| {
            ModelError(format!(
                "Failed to resolve maven components for module {name} ({id}) of type {module_type}."
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn factory_fixture() -> Value {
        json!({
            "version": "1.0.0",
            "servers": [
                {"id": "main", "name": "Main", "address": "mc.example.net:25566",
                 "minecraftVersion": "1.20.6", "mainServer": true, "modules": []},
                {"id": "legacy", "name": "Legacy", "address": "mc.example.net",
                 "minecraftVersion": "1.8.9", "mainServer": true, "modules": []},
                {"id": "modded", "name": "Modded", "address": "mc.example.net",
                 "minecraftVersion": "1.16.5", "modules": [
                    {"id": "mods/example.jar", "name": "Example", "type": "File",
                     "artifact": {"size": 1, "url": "http://x/example.jar", "path": "mods/example.jar"}},
                    {"id": "com.example:lib:1.0", "name": "Lib", "type": "Library", "required": null,
                     "artifact": {"size": 2, "url": "http://x/lib.jar"}}
                 ]}
            ]
        })
    }

    fn parse(v: Value) -> Result<Distribution, ModelError> {
        Distribution::from_value(v, Path::new("/common"), Path::new("/instance"))
    }

    fn default_vendor() -> JdkDistribution {
        JdkDistribution::default_for(current_platform())
    }

    #[test]
    fn resolves_the_main_server() {
        let d = parse(factory_fixture()).unwrap();
        assert_eq!(d.main_server().unwrap().id, "main");
        assert!(d.server_by_id("missing").is_none());
        // Later flags are cleared in memory.
        assert!(!d.server_by_id("legacy").unwrap().main_server);
    }

    #[test]
    fn first_server_is_main_without_flags() {
        let d = parse(json!({"servers": [
            {"id": "a", "address": "x", "mainServer": false, "modules": []},
            {"id": "b", "address": "x", "mainServer": false, "modules": []}
        ]}))
        .unwrap();
        assert_eq!(d.main_server_index, 0);
        assert!(d.servers[0].main_server);
        let empty = parse(json!({"servers": []})).unwrap();
        assert!(empty.main_server().is_none());
    }

    #[test]
    fn parses_addresses() {
        let d = parse(factory_fixture()).unwrap();
        let main = d.server_by_id("main").unwrap();
        assert_eq!(
            (main.hostname.as_str(), main.port),
            ("mc.example.net", 25566)
        );
        assert_eq!(d.server_by_id("legacy").unwrap().port, 25565);
        assert_eq!(parse_address("s", "host:").unwrap(), ("host".into(), 0));
        assert_eq!(
            parse_address("s", "host:abc").unwrap_err().0,
            "Malformed server address for s. Port must be an integer!"
        );
    }

    #[test]
    fn resolves_effective_java_options() {
        let d = parse(factory_fixture()).unwrap();
        let main = &d.server_by_id("main").unwrap().effective_java_options;
        assert_eq!(
            *main,
            EffectiveJavaOptions {
                supported: ">=21.x".into(),
                distribution: default_vendor(),
                suggested_major: 21
            }
        );
        let legacy = &d.server_by_id("legacy").unwrap().effective_java_options;
        assert_eq!(
            (legacy.supported.as_str(), legacy.suggested_major),
            ("8.x", 8)
        );
        let modded = &d.server_by_id("modded").unwrap().effective_java_options;
        assert_eq!(
            (modded.supported.as_str(), modded.suggested_major),
            ("8.x", 8)
        );
    }

    #[test]
    fn java_options_with_platform_and_arch_overrides() {
        let opts: JavaOptions = serde_json::from_value(json!({
            "distribution": "CORRETTO", "supported": ">=25", "suggestedMajor": 25,
            "platformOptions": [
                {"platform": "win32", "architecture": "arm64", "suggestedMajor": 17},
                {"platform": "linux", "architecture": "x64", "distribution": "TEMURIN", "supported": ">=21"}
            ]
        }))
        .unwrap();
        let o = |p, a| effective_java_options(Some(&opts), "26.3", p, a);
        // No override for darwin: server options.
        assert_eq!(
            o("darwin", "x64"),
            EffectiveJavaOptions {
                supported: ">=25".into(),
                distribution: JdkDistribution::Corretto,
                suggested_major: 25
            }
        );
        // Arch match replaces all three fields; the missing major falls back to the default.
        assert_eq!(
            o("linux", "x64"),
            EffectiveJavaOptions {
                supported: ">=21".into(),
                distribution: JdkDistribution::Temurin,
                suggested_major: 21
            }
        );
        // An entry for another arch counts as the platform option.
        assert_eq!(
            o("win32", "x64"),
            EffectiveJavaOptions {
                supported: ">=21.x".into(),
                distribution: JdkDistribution::Temurin,
                suggested_major: 17
            }
        );
        assert_eq!(o("win32", "arm64").suggested_major, 17);
        // Defaults per version.
        let none = |v| effective_java_options(None, v, "darwin", "arm64");
        assert_eq!(none("1.17.1").suggested_major, 17);
        assert_eq!(none("1.20.5").supported, ">=21.x");
        assert_eq!(none("1.20.5").distribution, JdkDistribution::Corretto);
    }

    #[test]
    fn resolves_paths_and_identifiers() {
        let d = parse(factory_fixture()).unwrap();
        let modded = d.server_by_id("modded").unwrap();
        let file = &modded.modules[0];
        assert_eq!(file.path, Path::new("/instance/modded/mods/example.jar"));
        assert!(file.maven.is_none());
        let lib = &modded.modules[1];
        assert_eq!(lib.versionless_identifier().unwrap(), "com.example:lib");
        assert_eq!(lib.maven_identifier().unwrap(), "com.example:lib:1.0@jar");
        assert_eq!(
            lib.extensionless_identifier().unwrap(),
            "com.example:lib:1.0"
        );
        assert!(lib.maven.is_some());
        assert_eq!(
            lib.required,
            Required {
                value: true,
                def: true
            }
        );
        assert_eq!(
            lib.path,
            Path::new("/common/libraries/com/example/lib/1.0/lib-1.0.jar")
        );
        assert!(!lib.has_sub_modules());
    }

    #[test]
    fn resolves_paths_per_type() {
        let d = parse(json!({"servers": [{"id": "s", "address": "h", "modules": [
            {"id": "net.fabricmc:fabric-loader:0.20.1", "type": "Fabric", "artifact": {"url": "u"},
             "subModules": [
                {"id": "26.3-fabric-0.20.1", "type": "VersionManifest", "artifact": {"url": "u", "path": "ignored"}}
             ]},
            {"id": "net.fabricmc:fabric-api:0.165.0-26.3", "type": "FabricMod", "artifact": {"url": "u"},
             "required": {"value": false}},
            {"id": "a:forgemod:1", "type": "ForgeMod", "artifact": {"url": "u"}, "required": {"def": false}},
            {"id": "net.authlib:authlib-injector:undefined", "type": "Library", "artifact": {"url": "u"}},
            {"id": "x:y:1", "type": "Weird", "artifact": {"url": "u"}},
            {"id": "servers.dat", "type": "File", "artifact": {"url": "u", "path": "servers.dat"}}
        ]}]}))
        .unwrap();
        let m = &d.servers[0].modules;
        assert_eq!(
            m[0].path,
            Path::new(
                "/common/libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar"
            )
        );
        assert_eq!(
            m[0].sub_modules[0].path,
            Path::new("/common/versions/26.3-fabric-0.20.1/26.3-fabric-0.20.1.json")
        );
        assert_eq!(
            m[1].path,
            Path::new(
                "/common/mods/fabric/net/fabricmc/fabric-api/0.165.0-26.3/fabric-api-0.165.0-26.3.jar"
            )
        );
        assert_eq!(
            m[1].required,
            Required {
                value: false,
                def: true
            }
        );
        assert_eq!(
            m[2].path,
            Path::new("/common/modstore/a/forgemod/1/forgemod-1.jar")
        );
        assert_eq!(
            m[2].required,
            Required {
                value: true,
                def: false
            }
        );
        assert_eq!(
            m[3].path,
            Path::new(
                "/common/libraries/net/authlib/authlib-injector/undefined/authlib-injector-undefined.jar"
            )
        );
        assert_eq!(m[4].path, Path::new("/instance/s/x/y/1/y-1.jar"));
        assert_eq!(m[5].path, Path::new("/instance/s/servers.dat"));
        assert_eq!(d.servers[0].all_modules().len(), 7);
    }

    #[test]
    fn rejects_invalid_modules() {
        let err = parse(json!({"servers": [{"id": "s", "address": "h", "modules": [
            {"id": "servers.dat", "name": "N", "type": "Library", "artifact": {"url": "u"}}
        ]}]}))
        .unwrap_err();
        assert_eq!(
            err.0,
            "Module N (servers.dat) of type Library must have a valid maven identifier!"
        );
        let err = parse(json!({"servers": [{"id": "s", "address": "h", "modules": [
            {"id": "servers.dat", "name": "N", "type": "File", "artifact": {"url": "u"}}
        ]}]}))
        .unwrap_err();
        assert!(
            err.0.ends_with(
                "must either declare an artifact path or have a valid maven identifier!"
            )
        );
        assert!(parse(json!({"servers": [{"id": "s", "address": "h"}]})).is_err());
        assert!(parse(json!({})).is_err());
        assert!(parse(json!([])).is_err());
    }

    #[test]
    fn rejects_paths_outside_base() {
        let err = parse(json!({"servers": [{"id": "s", "address": "h", "modules": [
            {"id": "f", "type": "File", "artifact": {"url": "u", "path": "../../etc/passwd"}}
        ]}]}))
        .unwrap_err();
        assert!(err.0.contains("outside its base directory"));
        assert_eq!(
            join_within(Path::new("/b"), "a/./c/../d"),
            Some(PathBuf::from("/b/a/d"))
        );
        assert_eq!(
            join_within(Path::new("/b"), "/abs"),
            Some(PathBuf::from("/b/abs"))
        );
        assert_eq!(join_within(Path::new("/b"), "a/../.."), None);
    }

    #[test]
    fn module_type_strings() {
        assert_eq!(ModuleType::parse("File"), ModuleType::File);
        assert_eq!(ModuleType::File.as_str(), "File");
        for t in [
            "Library",
            "ForgeHosted",
            "Forge",
            "Fabric",
            "LiteLoader",
            "ForgeMod",
            "FabricMod",
            "LiteMod",
            "File",
            "VersionManifest",
        ] {
            assert_eq!(ModuleType::parse(t).as_str(), t);
            assert!(!matches!(ModuleType::parse(t), ModuleType::Unknown(_)));
        }
        assert_eq!(
            ModuleType::parse("file"),
            ModuleType::Unknown("file".into())
        );
        assert_eq!(JdkDistribution::Corretto.as_str(), "CORRETTO");
    }

    #[test]
    fn ignores_unknown_and_mistyped_fields() {
        let d = parse(json!({"version": 2, "extra": 1, "servers": [{
            "id": "s", "address": "h", "mainServer": 1, "autoconnect": "yes",
            "javaOptions": {"distribution": "ZULU", "suggestedMajor": "x"},
            "modules": [{"id": "a:b:1", "type": "Library", "artifact": {"size": "big", "url": "u"}, "foo": true}]
        }]}))
        .unwrap();
        assert_eq!(d.version, None);
        assert!(d.servers[0].autoconnect);
        assert_eq!(d.servers[0].modules[0].artifact.size, 0);
        assert_eq!(d.raw["extra"], 1);
    }
}
