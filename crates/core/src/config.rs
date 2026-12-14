//! Launcher configuration (`config.json`).
//!
//! The file format is shared with older launcher versions: the same keys, the
//! same 4-space pretty JSON without a trailing newline, and key order kept as
//! it was read. The document is held as an ordered [`serde_json::Value`] so
//! that unknown keys (settings of older launchers, `microsoft` accounts) survive a
//! load and save. Typed views ([`Account`], [`JavaConfig`],
//! [`ModConfiguration`]) are read from and written back into that document.
//!
//! All setters change memory only; call [`Config::save`] to persist.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::paths;

const TARGET: &str = "ConfigManager";

/// Keys whose object values `validateKeySet` does not descend into.
const VALIDATION_BLACKLIST: [&str; 2] = ["authenticationDatabase", "javaConfig"];

/// Folder name (under the OS temp dir) for extracted natives.
pub const TEMP_NATIVE_FOLDER: &str = "WCNatives";

const GIB: u64 = 1024 * 1024 * 1024;

/// G1 options used for Java 9+ servers.
pub const G1_JVM_OPTIONS: [&str; 6] = [
    "-XX:+UnlockExperimentalVMOptions",
    "-XX:+UseG1GC",
    "-XX:G1NewSizePercent=20",
    "-XX:G1ReservePercent=20",
    "-XX:MaxGCPauseMillis=50",
    "-XX:G1HeapRegionSize=32M",
];

/// CMS options used for Java 8 servers.
pub const CMS_JVM_OPTIONS: [&str; 4] = [
    "-XX:+UseConcMarkSweepGC",
    "-XX:+CMSIncrementalMode",
    "-XX:-UseAdaptiveSizePolicy",
    "-Xmn128M",
];

/// An entry of `authenticationDatabase`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// `"mojang"` for every account the launcher creates. Old files may hold
    /// `"microsoft"`; the launch code maps that to user type `msa`.
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(rename = "accessToken", default)]
    pub access_token: String,
    #[serde(default)]
    pub uuid: String,
    /// Website login name from the deep link.
    #[serde(default)]
    pub username: String,
    /// Player name; refreshed from the auth server.
    #[serde(rename = "displayName", default)]
    pub display_name: String,
    /// Website login of the user the players belong to; empty when the link
    /// did not carry it.
    #[serde(rename = "userLogin", default)]
    pub user_login: String,
    /// Yggdrasil host the account signed in at (from the login link). Empty
    /// for older accounts.
    #[serde(rename = "authHost", default)]
    pub auth_host: String,
    /// Unknown keys, kept as they were.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Account {
    /// Yggdrasil host of the account when it is a CraftGame host. `None`
    /// for accounts without one (stored before the host was kept): they
    /// have to sign in again.
    pub fn auth_host(&self) -> Option<&str> {
        crate::endpoints::is_trusted_auth_host(&self.auth_host).then_some(self.auth_host.as_str())
    }
}

/// Per-server Java settings (`javaConfig.<serverId>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JavaConfig {
    /// RAM string such as `"4G"` or `"3584M"`.
    #[serde(rename = "minRAM")]
    pub min_ram: String,
    #[serde(rename = "maxRAM")]
    pub max_ram: String,
    /// Selected Java executable, `None` until one is found or chosen.
    pub executable: Option<String>,
    #[serde(rename = "jvmOptions")]
    pub jvm_options: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Enabled state of an optional mod.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModSetting {
    Enabled(bool),
    /// A mod with optional sub-mods.
    Nested {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<bool>,
        #[serde(default)]
        mods: ModMap,
    },
}

impl ModSetting {
    /// Whether the mod is enabled: a bool as is, an object's `value`
    /// defaulting to true.
    pub fn is_enabled(&self) -> bool {
        match self {
            ModSetting::Enabled(v) => *v,
            ModSetting::Nested { value, .. } => value.unwrap_or(true),
        }
    }
}

/// Ordered map of versionless maven id to [`ModSetting`].
pub type ModMap = indexmap::IndexMap<String, ModSetting>;

/// `isModEnabled`: the stored setting, or the module's `required.def`
/// (default true) when nothing is stored.
pub fn is_mod_enabled(setting: Option<&ModSetting>, required_def: Option<bool>) -> bool {
    setting.map_or(required_def.unwrap_or(true), ModSetting::is_enabled)
}

/// Mod choices of one server (an item of `modConfigurations`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModConfiguration {
    pub id: String,
    #[serde(default)]
    pub mods: ModMap,
}

/// Config shared between the UI and background tasks. Do not hold the
/// lock across an `.await`.
pub type SharedConfig = std::sync::Arc<std::sync::Mutex<Config>>;

/// The loaded config document plus its location.
#[derive(Debug, Clone)]
pub struct Config {
    launcher_dir: PathBuf,
    legacy_path: PathBuf,
    default_data_dir: PathBuf,
    doc: Map<String, Value>,
}

/// Default config document.
pub fn default_config(data_dir: &Path) -> Map<String, Value> {
    let value = json!({
        "settings": {
            "game": {
                "resWidth": 1280,
                "resHeight": 720,
                "fullscreen": false,
                "autoConnect": true,
                "launchDetached": true
            },
            "launcher": {
                "allowPrerelease": false,
                "dataDirectory": data_dir.to_string_lossy()
            }
        },
        "clientToken": null,
        "selectedServer": null,
        "selectedAccount": null,
        "authenticationDatabase": {},
        "modConfigurations": [],
        "javaConfig": {}
    });
    match value {
        Value::Object(map) => map,
        _ => unreachable!(),
    }
}

/// `validateKeySet`: adds keys of `src` missing in `dest`, recursively.
///
/// It never removes keys and never fixes primitive types; an explicit
/// `null` leaf is kept. New keys go to the end of the object.
///
/// Where the default is an object or array and `dest`
/// holds a value of another type (including `null`), the default replaces
/// it and a warning is logged.
pub fn validate_key_set(src: &Map<String, Value>, dest: &mut Map<String, Value>) {
    for (key, default) in src {
        match dest.get_mut(key) {
            None => {
                dest.insert(key.clone(), default.clone());
            }
            Some(current) => {
                let wrong_type = match default {
                    Value::Object(_) => !current.is_object(),
                    Value::Array(_) => !current.is_array(),
                    _ => false,
                };
                if wrong_type {
                    tracing::warn!(target: TARGET, "Config key '{key}' has the wrong type, resetting it to the default.");
                    *current = default.clone();
                } else if let (Value::Object(src_obj), Value::Object(dest_obj)) = (default, current)
                    && !VALIDATION_BLACKLIST.contains(&key.as_str())
                {
                    validate_key_set(src_obj, dest_obj);
                }
            }
        }
    }
}

impl Config {
    /// Loads the config from the standard locations, see [`Config::load_from`].
    pub fn load() -> Config {
        Config::load_from(
            &paths::launcher_dir(),
            &paths::legacy_config_path(),
            &paths::data_path(),
        )
    }

    /// Loads `launcher_dir/config.json`.
    ///
    /// 1. A missing file is moved from `legacy_path` if that exists, else
    ///    the defaults are written.
    /// 2. Malformed JSON resets the config to the defaults.
    /// 3. Missing keys are filled by [`validate_key_set`] and the file is
    ///    rewritten.
    ///
    /// Recovery rules, none of which change the file format: a UTF-8 BOM is
    /// accepted; a top-level value that is not an object counts as corrupt;
    /// a corrupt file is copied to `config.json.bak` before the reset, so
    /// accounts are not lost silently. Save errors are logged, not
    /// returned.
    pub fn load_from(launcher_dir: &Path, legacy_path: &Path, default_data_dir: &Path) -> Config {
        let mut config = Config {
            launcher_dir: launcher_dir.to_path_buf(),
            legacy_path: legacy_path.to_path_buf(),
            default_data_dir: default_data_dir.to_path_buf(),
            doc: default_config(default_data_dir),
        };
        let path = config.path();
        let defaults = config.doc.clone();

        if !path.exists() {
            if let Err(e) = std::fs::create_dir_all(launcher_dir) {
                tracing::error!(target: TARGET, "Failed to create {}: {e}", launcher_dir.display());
            }
            let moved = config.legacy_path.exists()
                && match std::fs::rename(&config.legacy_path, &path) {
                    Ok(()) => true,
                    Err(_) => copy_and_delete(&config.legacy_path, &path),
                };
            if !moved {
                config.save_logged();
                tracing::info!(target: TARGET, "Successfully Loaded");
                return config;
            }
        }

        match read_document(&path) {
            Ok(mut doc) => {
                validate_key_set(&defaults, &mut doc);
                config.doc = doc;
            }
            Err(e) => {
                tracing::error!(target: TARGET, "{e}");
                tracing::info!(target: TARGET, "Configuration file contains malformed JSON or is corrupt.");
                tracing::info!(target: TARGET, "Generating a new configuration file.");
                let backup = path.with_extension("json.bak");
                if let Err(e) = std::fs::copy(&path, &backup) {
                    tracing::warn!(target: TARGET, "Failed to back up the corrupt config: {e}");
                }
                let _ = std::fs::create_dir_all(launcher_dir);
            }
        }
        config.save_logged();
        tracing::info!(target: TARGET, "Successfully Loaded");
        config
    }

    /// Builds a config from a document in memory, without touching disk.
    /// Missing keys are filled as on load.
    pub fn from_document(
        mut doc: Map<String, Value>,
        launcher_dir: &Path,
        default_data_dir: &Path,
    ) -> Config {
        validate_key_set(&default_config(default_data_dir), &mut doc);
        Config {
            launcher_dir: launcher_dir.to_path_buf(),
            legacy_path: default_data_dir.join("config.json"),
            default_data_dir: default_data_dir.to_path_buf(),
            doc,
        }
    }

    /// Path of `config.json`.
    pub fn path(&self) -> PathBuf {
        self.launcher_dir.join("config.json")
    }

    /// The raw document, for keys without a typed accessor.
    pub fn document(&self) -> &Map<String, Value> {
        &self.doc
    }

    /// Mutable raw document.
    pub fn document_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.doc
    }

    /// Serializes the document like `JSON.stringify(config, null, 4)`.
    pub fn to_json_string(&self) -> String {
        to_pretty_json(&Value::Object(self.doc.clone()))
    }

    /// Writes the config. Atomic (temp file plus rename).
    pub fn save(&self) -> std::io::Result<()> {
        let path = self.path();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json_string())?;
        std::fs::rename(&tmp, &path)
    }

    fn save_logged(&self) {
        if let Err(e) = self.save() {
            tracing::error!(target: TARGET, "Failed to save the configuration: {e}");
        }
    }

    // --- directories ---

    /// Launcher directory.
    pub fn launcher_directory(&self) -> &Path {
        &self.launcher_dir
    }

    /// `settings.launcher.dataDirectory`, or the default data path when it
    /// is not a string.
    pub fn data_directory(&self) -> PathBuf {
        match self.get(&["settings", "launcher", "dataDirectory"]) {
            Some(Value::String(s)) => PathBuf::from(s),
            _ => self.default_data_dir.clone(),
        }
    }

    pub fn set_data_directory(&mut self, dir: impl AsRef<Path>) {
        let dir = dir.as_ref().to_string_lossy().into_owned();
        self.set(
            &["settings", "launcher", "dataDirectory"],
            Value::String(dir),
        );
    }

    /// `<dataDirectory>/common`.
    pub fn common_directory(&self) -> PathBuf {
        self.data_directory().join("common")
    }

    /// `<dataDirectory>/instances`.
    pub fn instance_directory(&self) -> PathBuf {
        self.data_directory().join("instances")
    }

    /// `<tmp>/WCNatives`.
    pub fn temp_native_folder() -> PathBuf {
        std::env::temp_dir().join(TEMP_NATIVE_FOLDER)
    }

    // --- top-level values ---

    pub fn client_token(&self) -> Option<String> {
        self.get_str(&["clientToken"])
    }

    pub fn set_client_token(&mut self, token: Option<&str>) {
        self.set(&["clientToken"], opt_string(token));
    }

    pub fn selected_server(&self) -> Option<String> {
        self.get_str(&["selectedServer"])
    }

    pub fn set_selected_server(&mut self, server_id: Option<&str>) {
        self.set(&["selectedServer"], opt_string(server_id));
    }

    /// Key of the selected account in `authenticationDatabase`.
    pub fn selected_account_key(&self) -> Option<String> {
        self.get_str(&["selectedAccount"])
    }

    // --- accounts ---

    /// All accounts in file order, keyed by their map key.
    pub fn auth_accounts(&self) -> Vec<(String, Account)> {
        let Some(Value::Object(db)) = self.doc.get("authenticationDatabase") else {
            return Vec::new();
        };
        db.iter()
            .filter_map(|(k, v)| Some((k.clone(), serde_json::from_value(v.clone()).ok()?)))
            .collect()
    }

    /// Account stored under `key`.
    pub fn auth_account(&self, key: &str) -> Option<Account> {
        let v = self.auth_db()?.get(key)?;
        serde_json::from_value(v.clone()).ok()
    }

    /// The selected account (`getAccount()`).
    pub fn account(&self) -> Option<Account> {
        self.auth_account(&self.selected_account_key()?)
    }

    /// `addCgnAccount`: stores a `mojang` account under the untrimmed `uuid`
    /// and selects it. The `uuid`, `username` and `displayName` fields are
    /// trimmed. `username` is required by the type, so the
    /// selection cannot point to a missing entry.
    pub fn add_cgn_account(&mut self, uuid: &str, access_token: &str, username: &str) -> Account {
        let account = Account {
            kind: "mojang".into(),
            access_token: access_token.into(),
            uuid: uuid.trim().into(),
            username: username.trim().into(),
            display_name: username.trim().into(),
            user_login: String::new(),
            auth_host: String::new(),
            extra: Map::new(),
        };
        self.set(&["selectedAccount"], Value::String(uuid.into()));
        let value = serde_json::to_value(&account).expect("account serializes");
        self.auth_db_mut().insert(uuid.into(), value);
        account
    }

    /// Sets the Yggdrasil host of the account under `key`.
    pub fn set_account_auth_host(&mut self, key: &str, host: &str) {
        if let Some(Value::Object(entry)) = self.auth_db_mut().get_mut(key) {
            entry.insert("authHost".into(), Value::String(host.into()));
        }
    }

    /// Sets the website login of the account under `key`.
    pub fn set_account_user(&mut self, key: &str, user: &str) {
        if let Some(Value::Object(entry)) = self.auth_db_mut().get_mut(key) {
            entry.insert("userLogin".into(), Value::String(user.into()));
        }
    }

    /// `updateCgnAuthAccount`: sets `accessToken`, `displayName` and
    /// `type = "mojang"` on the entry under `key`, keeping its other fields.
    /// Returns `None` when the entry is missing.
    pub fn update_cgn_auth_account(
        &mut self,
        key: &str,
        display_name: &str,
        access_token: &str,
    ) -> Option<Account> {
        let Some(Value::Object(entry)) = self.auth_db_mut().get_mut(key) else {
            return None;
        };
        entry.insert("accessToken".into(), Value::String(access_token.into()));
        entry.insert("displayName".into(), Value::String(display_name.into()));
        entry.insert("type".into(), Value::String("mojang".into()));
        self.auth_account(key)
    }

    /// `removeAuthAccount`: deletes the entry. If it was selected, selects the
    /// first remaining account, or clears `selectedAccount` and
    /// `clientToken` when none is left. Returns false if it did not exist.
    pub fn remove_auth_account(&mut self, key: &str) -> bool {
        if self.auth_db_mut().shift_remove(key).is_none() {
            return false;
        }
        if self.selected_account_key().as_deref() == Some(key) {
            match self.auth_db().and_then(|db| db.keys().next().cloned()) {
                Some(first) => self.set(&["selectedAccount"], Value::String(first)),
                None => {
                    self.set(&["selectedAccount"], Value::Null);
                    self.set(&["clientToken"], Value::Null);
                }
            }
        }
        true
    }

    /// Selects the account under `key` if it exists.
    pub fn set_selected_account(&mut self, key: &str) -> Option<Account> {
        let account = self.auth_account(key)?;
        self.set(&["selectedAccount"], Value::String(key.into()));
        Some(account)
    }

    fn auth_db(&self) -> Option<&Map<String, Value>> {
        self.doc.get("authenticationDatabase")?.as_object()
    }

    fn auth_db_mut(&mut self) -> &mut Map<String, Value> {
        object_entry(&mut self.doc, "authenticationDatabase")
    }

    // --- mod configurations ---

    /// All mod configurations; items that do not parse are skipped.
    pub fn mod_configurations(&self) -> Vec<ModConfiguration> {
        match self.doc.get("modConfigurations") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn set_mod_configurations(&mut self, configs: &[ModConfiguration]) {
        let value = serde_json::to_value(configs).expect("mod configurations serialize");
        self.doc.insert("modConfigurations".into(), value);
    }

    /// First configuration whose `id` matches.
    pub fn mod_configuration(&self, server_id: &str) -> Option<ModConfiguration> {
        self.mod_configurations()
            .into_iter()
            .find(|c| c.id == server_id)
    }

    /// Replaces the first entry whose `id` is `server_id`, else appends.
    pub fn set_mod_configuration(&mut self, server_id: &str, config: &ModConfiguration) {
        let value = serde_json::to_value(config).expect("mod configuration serializes");
        let items = match self
            .doc
            .entry("modConfigurations")
            .or_insert_with(|| json!([]))
        {
            Value::Array(items) => items,
            other => {
                *other = json!([]);
                other.as_array_mut().unwrap()
            }
        };
        match items
            .iter_mut()
            .find(|v| v.get("id").and_then(Value::as_str) == Some(server_id))
        {
            Some(slot) => *slot = value,
            None => items.push(value),
        }
    }

    // --- java config ---

    /// Java settings of a server, `None` if absent or malformed.
    pub fn java_config(&self, server_id: &str) -> Option<JavaConfig> {
        let v = self.doc.get("javaConfig")?.as_object()?.get(server_id)?;
        serde_json::from_value(v.clone()).ok()
    }

    /// Stores the Java settings of a server, keeping its unknown keys.
    pub fn set_java_config(&mut self, server_id: &str, config: &JavaConfig) {
        let Value::Object(new) = serde_json::to_value(config).expect("java config serializes")
        else {
            unreachable!()
        };
        let java = object_entry(&mut self.doc, "javaConfig");
        match java.get_mut(server_id) {
            Some(Value::Object(existing)) => existing.extend(new),
            _ => {
                java.insert(server_id.into(), Value::Object(new));
            }
        }
    }

    /// `ensureJavaConfig`: creates the server entry when the key is absent
    /// (an existing `null` counts as present). Uses G1 options when
    /// `suggested_major > 8`, else CMS. `recommended_ram_mib` is the
    /// distribution's `javaOptions.ram.recommended`.
    pub fn ensure_java_config(
        &mut self,
        server_id: &str,
        suggested_major: u32,
        recommended_ram_mib: Option<u64>,
    ) {
        if object_entry(&mut self.doc, "javaConfig").contains_key(server_id) {
            return;
        }
        let ram = resolve_selected_ram(recommended_ram_mib, total_memory());
        let options: &[&str] = if suggested_major > 8 {
            &G1_JVM_OPTIONS
        } else {
            &CMS_JVM_OPTIONS
        };
        let config = JavaConfig {
            min_ram: ram.clone(),
            max_ram: ram,
            executable: None,
            jvm_options: options.iter().map(|s| s.to_string()).collect(),
            extra: Map::new(),
        };
        self.set_java_config(server_id, &config);
    }

    pub fn min_ram(&self, server_id: &str) -> Option<String> {
        self.java_config(server_id).map(|c| c.min_ram)
    }

    pub fn set_min_ram(&mut self, server_id: &str, ram: &str) {
        self.set_java_field(server_id, "minRAM", Value::String(ram.into()));
    }

    pub fn max_ram(&self, server_id: &str) -> Option<String> {
        self.java_config(server_id).map(|c| c.max_ram)
    }

    pub fn set_max_ram(&mut self, server_id: &str, ram: &str) {
        self.set_java_field(server_id, "maxRAM", Value::String(ram.into()));
    }

    pub fn java_executable(&self, server_id: &str) -> Option<String> {
        self.java_config(server_id)?.executable
    }

    pub fn set_java_executable(&mut self, server_id: &str, executable: Option<&str>) {
        self.set_java_field(server_id, "executable", opt_string(executable));
    }

    pub fn jvm_options(&self, server_id: &str) -> Option<Vec<String>> {
        self.java_config(server_id).map(|c| c.jvm_options)
    }

    pub fn set_jvm_options(&mut self, server_id: &str, options: &[String]) {
        self.set_java_field(server_id, "jvmOptions", json!(options));
    }

    fn set_java_field(&mut self, server_id: &str, key: &str, value: Value) {
        let java = object_entry(&mut self.doc, "javaConfig");
        let entry = match java.entry(server_id).or_insert_with(|| json!({})) {
            Value::Object(o) => o,
            other => {
                *other = json!({});
                other.as_object_mut().unwrap()
            }
        };
        entry.insert(key.into(), value);
    }

    // --- game settings ---

    /// `settings.game.resWidth`; a string is read with `parseInt`, any other
    /// non-number gives the default 1280.
    pub fn game_width(&self) -> i64 {
        self.get_int(&["settings", "game", "resWidth"])
            .unwrap_or(1280)
    }

    pub fn set_game_width(&mut self, width: i64) {
        self.set(&["settings", "game", "resWidth"], json!(width));
    }

    /// `settings.game.resHeight`, default 720.
    pub fn game_height(&self) -> i64 {
        self.get_int(&["settings", "game", "resHeight"])
            .unwrap_or(720)
    }

    pub fn set_game_height(&mut self, height: i64) {
        self.set(&["settings", "game", "resHeight"], json!(height));
    }

    pub fn fullscreen(&self) -> bool {
        self.get_bool(&["settings", "game", "fullscreen"])
            .unwrap_or(false)
    }

    pub fn set_fullscreen(&mut self, value: bool) {
        self.set(&["settings", "game", "fullscreen"], Value::Bool(value));
    }

    pub fn auto_connect(&self) -> bool {
        self.get_bool(&["settings", "game", "autoConnect"])
            .unwrap_or(true)
    }

    pub fn set_auto_connect(&mut self, value: bool) {
        self.set(&["settings", "game", "autoConnect"], Value::Bool(value));
    }

    /// `settings.game.launchDetached`. The value is exposed for completeness but nothing uses it.
    pub fn launch_detached(&self) -> bool {
        self.get_bool(&["settings", "game", "launchDetached"])
            .unwrap_or(true)
    }

    pub fn set_launch_detached(&mut self, value: bool) {
        self.set(&["settings", "game", "launchDetached"], Value::Bool(value));
    }

    // --- launcher settings ---

    pub fn allow_prerelease(&self) -> bool {
        self.get_bool(&["settings", "launcher", "allowPrerelease"])
            .unwrap_or(false)
    }

    pub fn set_allow_prerelease(&mut self, value: bool) {
        self.set(
            &["settings", "launcher", "allowPrerelease"],
            Value::Bool(value),
        );
    }

    // --- raw helpers ---

    fn get(&self, path: &[&str]) -> Option<&Value> {
        let (first, rest) = path.split_first()?;
        let mut cur = self.doc.get(*first)?;
        for key in rest {
            cur = cur.as_object()?.get(*key)?;
        }
        Some(cur)
    }

    fn get_str(&self, path: &[&str]) -> Option<String> {
        self.get(path)?.as_str().map(str::to_owned)
    }

    fn get_bool(&self, path: &[&str]) -> Option<bool> {
        self.get(path)?.as_bool()
    }

    fn get_int(&self, path: &[&str]) -> Option<i64> {
        match self.get(path)? {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
            Value::String(s) => parse_int(s),
            _ => None,
        }
    }

    /// Sets a value, creating (or replacing non-object) parents as needed.
    fn set(&mut self, path: &[&str], value: Value) {
        let (last, parents) = path.split_last().expect("non-empty path");
        let mut cur = &mut self.doc;
        for key in parents {
            cur = object_entry(cur, key);
        }
        cur.insert((*last).into(), value);
    }
}

fn opt_string(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |s| Value::String(s.into()))
}

/// Object under `key`, created or replacing a non-object value.
fn object_entry<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = map.entry(key).or_insert_with(|| json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    slot.as_object_mut().unwrap()
}

fn read_document(path: &Path) -> Result<Map<String, Value>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str(text).map_err(|e| e.to_string())? {
        Value::Object(map) => Ok(map),
        _ => Err("config root is not a JSON object".into()),
    }
}

fn copy_and_delete(from: &Path, to: &Path) -> bool {
    match std::fs::copy(from, to).and_then(|_| std::fs::remove_file(from)) {
        Ok(()) => true,
        Err(e) => {
            tracing::error!(target: TARGET, "Failed to move the legacy config: {e}");
            false
        }
    }
}

/// `JSON.stringify(value, null, 4)`.
pub fn to_pretty_json(value: &Value) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    value.serialize(&mut ser).expect("JSON value serializes");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

/// Like `parseInt(s, 10)`: optional sign and leading digits after whitespace.
pub fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (sign, digits) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end].parse::<i64>().ok().map(|n| sign * n)
}

/// Like `parseFloat`: the longest leading decimal number.
pub fn parse_float(s: &str) -> Option<f64> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    let mut best = None;
    while end < bytes.len() {
        match bytes[end] {
            b'0'..=b'9' => seen_digit = true,
            b'.' if !seen_dot => seen_dot = true,
            _ => break,
        }
        end += 1;
        if seen_digit {
            best = Some(end);
        }
    }
    best.and_then(|e| s[..e].parse().ok())
}

/// `validateGameWidth/Height`: `parseInt` gives an integer `>= 0`.
pub fn validate_game_dimension(value: &str) -> bool {
    parse_int(value).is_some_and(|n| n >= 0)
}

/// Total system memory in bytes, 0 when it cannot be read.
pub fn total_memory() -> u64 {
    match sysinfo::System::new() {
        Ok(mut sys) => {
            sys.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
            sys.total_memory()
        }
        Err(_) => 0,
    }
}

/// `resolveSelectedRAM`: the recommended MiB as `"<n>M"`, else 4G, 3G or
/// 2G by total memory (>= 8 GiB, >= 6 GiB, less).
pub fn resolve_selected_ram(recommended_mib: Option<u64>, total_mem: u64) -> String {
    if let Some(mib) = recommended_mib {
        return format!("{mib}M");
    }
    if total_mem >= 8 * GIB {
        "4G".into()
    } else if total_mem >= 6 * GIB {
        "3G".into()
    } else {
        "2G".into()
    }
}

/// `getAbsoluteMinRAM`: slider minimum in GiB.
pub fn absolute_min_ram(minimum_mib: Option<u64>, total_mem: u64) -> f64 {
    match minimum_mib {
        Some(mib) => mib as f64 / 1024.0,
        None if total_mem >= 6 * GIB => 3.0,
        None => 2.0,
    }
}

/// `getAbsoluteMaxRAM`: slider maximum in whole GiB.
pub fn absolute_max_ram(total_mem: u64) -> f64 {
    let mem = total_mem as f64;
    let over16 = mem - (16 * GIB) as f64;
    let reserved = if over16 > 0.0 {
        (over16 / 8.0).trunc() + (4 * GIB) as f64
    } else {
        mem / 4.0
    };
    ((mem - reserved) / GIB as f64).floor()
}

/// RAM string to GiB as the settings slider reads it: `"NNNM"` is
/// NNN/1024, anything else goes through `parseFloat` (`"4G"` gives 4).
pub fn ram_to_gib(ram: &str) -> Option<f64> {
    match ram.strip_suffix('M') {
        Some(mib) => parse_float(mib).map(|m| m / 1024.0),
        None => parse_float(ram),
    }
}

/// GiB from the settings slider to a RAM string: `"3584M"` for 3.5,
/// `"4G"` for 4.
pub fn gib_to_ram(gib: f64) -> String {
    if gib.fract() != 0.0 {
        format!("{}M", gib * 1024.0)
    } else {
        format!("{}G", gib as i64)
    }
}

/// JVM options from the settings text field: split on whitespace.
pub fn parse_jvm_options(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
    "settings": {
        "game": {
            "resWidth": 1280,
            "resHeight": 720,
            "fullscreen": false,
            "autoConnect": true,
            "launchDetached": true
        },
        "launcher": {
            "allowPrerelease": false,
            "dataDirectory": "C:\\Users\\u\\AppData\\Roaming\\.cgnml"
        }
    },
    "clientToken": "2f1c",
    "selectedServer": "cgn-main-1.20.1",
    "selectedAccount": "6c9e0b1e",
    "authenticationDatabase": {
        "6c9e0b1e": {
            "type": "mojang",
            "accessToken": "eyJ",
            "uuid": "6c9e0b1e",
            "username": "Nick",
            "displayName": "Nick"
        },
        "ms-1": {
            "type": "microsoft",
            "accessToken": "ms",
            "uuid": "ms-1",
            "username": "Old",
            "displayName": "Old",
            "expiresAt": "2023-01-01T00:00:00.000Z",
            "microsoft": {
                "access_token": "x",
                "expires_at": 123
            }
        }
    },
    "modConfigurations": [
        {
            "id": "cgn-main-1.20.1",
            "mods": {
                "net.example:optionalmod": true,
                "net.example:parentmod": {
                    "value": true,
                    "mods": {
                        "net.example:childmod": false
                    }
                }
            }
        }
    ],
    "javaConfig": {
        "cgn-main-1.20.1": {
            "minRAM": "4G",
            "maxRAM": "4G",
            "executable": "C:\\java\\bin\\javaw.exe",
            "jvmOptions": [
                "-XX:+UnlockExperimentalVMOptions",
                "-XX:+UseG1GC"
            ]
        }
    }
}"#;

    struct Env {
        tmp: tempfile::TempDir,
    }

    impl Env {
        fn new() -> Env {
            Env {
                tmp: tempfile::tempdir().unwrap(),
            }
        }
        fn launcher(&self) -> PathBuf {
            self.tmp.path().join("userData")
        }
        fn data(&self) -> PathBuf {
            self.tmp.path().join(".cgnml")
        }
        fn legacy(&self) -> PathBuf {
            self.data().join("config.json")
        }
        fn load(&self) -> Config {
            Config::load_from(&self.launcher(), &self.legacy(), &self.data())
        }
        fn file(&self) -> String {
            std::fs::read_to_string(self.launcher().join("config.json")).unwrap()
        }
        fn write(&self, text: &str) {
            std::fs::create_dir_all(self.launcher()).unwrap();
            std::fs::write(self.launcher().join("config.json"), text).unwrap();
        }
    }

    #[test]
    fn loads_defaults_and_persists_changes() {
        let env = Env::new();
        let mut c = env.load();
        assert!(env.launcher().join("config.json").exists());
        assert_eq!(c.launcher_directory(), env.launcher());

        c.set_data_directory("/data/x");
        assert_eq!(c.data_directory(), PathBuf::from("/data/x"));
        assert_eq!(c.common_directory(), PathBuf::from("/data/x/common"));
        assert_eq!(c.instance_directory(), PathBuf::from("/data/x/instances"));

        c.add_cgn_account("uuid-1", "tok", "User@Example.com");
        assert_eq!(c.account().unwrap().uuid, "uuid-1");
        assert_eq!(c.account().unwrap().display_name, "User@Example.com");
        c.update_cgn_auth_account("uuid-1", "Display", "tok2")
            .unwrap();
        assert_eq!(c.account().unwrap().display_name, "Display");
        assert_eq!(c.account().unwrap().access_token, "tok2");

        c.set_selected_server(Some("srv-1"));
        assert_eq!(c.selected_server().as_deref(), Some("srv-1"));
        c.set_client_token(Some("ct"));
        assert_eq!(c.client_token().as_deref(), Some("ct"));

        c.set_mod_configurations(&[]);
        c.set_mod_configuration(
            "srv-1",
            &ModConfiguration {
                id: "srv-1".into(),
                mods: ModMap::new(),
            },
        );
        assert_eq!(c.mod_configuration("srv-1").unwrap().id, "srv-1");
        assert!(c.mod_configuration("nope").is_none());

        c.ensure_java_config("srv-1", 17, None);
        assert_eq!(c.java_executable("srv-1"), None);
        assert_eq!(c.jvm_options("srv-1").unwrap()[1], "-XX:+UseG1GC");
        c.set_min_ram("srv-1", "5G");
        c.set_max_ram("srv-1", "6G");
        c.set_java_executable("srv-1", Some("/java"));
        c.set_jvm_options("srv-1", &["-X".to_string()]);
        assert_eq!(c.min_ram("srv-1").as_deref(), Some("5G"));
        assert_eq!(c.max_ram("srv-1").as_deref(), Some("6G"));
        assert_eq!(c.java_executable("srv-1").as_deref(), Some("/java"));
        assert_eq!(c.jvm_options("srv-1").unwrap()[0], "-X");

        c.set_game_width(parse_int("1920").unwrap());
        c.set_game_height(parse_int("1080").unwrap());
        c.set_fullscreen(true);
        c.set_auto_connect(false);
        c.set_allow_prerelease(true);
        assert_eq!(c.game_width(), 1920);
        assert_eq!(c.game_height(), 1080);
        assert!(c.fullscreen());
        assert!(!c.auto_connect());
        assert!(c.allow_prerelease());

        c.save().unwrap();
        let file: Value = serde_json::from_str(&env.file()).unwrap();
        assert_eq!(file["settings"]["game"]["resWidth"], 1920);
        assert_eq!(file["selectedServer"], "srv-1");
        assert_eq!(file["settings"]["launcher"]["allowPrerelease"], true);
    }

    #[test]
    fn game_dimension_validators() {
        assert!(validate_game_dimension("100"));
        assert!(!validate_game_dimension("x"));
        assert!(validate_game_dimension("200"));
        assert!(!validate_game_dimension("-5"));
        assert!(validate_game_dimension("12abc"));
        assert_eq!(parse_int("1920px"), Some(1920));
    }

    #[test]
    fn default_file_matches_js_format() {
        let env = Env::new();
        env.load();
        let data = env.data().to_string_lossy().replace('\\', "\\\\");
        let expected = format!(
            "{{\n    \"settings\": {{\n        \"game\": {{\n            \"resWidth\": 1280,\n            \"resHeight\": 720,\n            \"fullscreen\": false,\n            \"autoConnect\": true,\n            \"launchDetached\": true\n        }},\n        \"launcher\": {{\n            \"allowPrerelease\": false,\n            \"dataDirectory\": \"{data}\"\n        }}\n    }},\n    \"clientToken\": null,\n    \"selectedServer\": null,\n    \"selectedAccount\": null,\n    \"authenticationDatabase\": {{}},\n    \"modConfigurations\": [],\n    \"javaConfig\": {{}}\n}}"
        );
        assert_eq!(env.file(), expected);
    }

    #[test]
    fn realistic_file_round_trips_unchanged() {
        let env = Env::new();
        env.write(SAMPLE);
        let c = env.load();
        assert_eq!(env.file(), SAMPLE);

        assert_eq!(c.selected_server().as_deref(), Some("cgn-main-1.20.1"));
        assert_eq!(c.account().unwrap().display_name, "Nick");
        let accounts = c.auth_accounts();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[1].1.kind, "microsoft");
        assert!(accounts[1].1.extra.contains_key("microsoft"));
        let java = c.java_config("cgn-main-1.20.1").unwrap();
        assert_eq!(java.executable.as_deref(), Some("C:\\java\\bin\\javaw.exe"));
        let mods = c.mod_configuration("cgn-main-1.20.1").unwrap();
        assert!(mods.mods["net.example:optionalmod"].is_enabled());
        let ModSetting::Nested { mods: children, .. } = &mods.mods["net.example:parentmod"] else {
            panic!("nested mod expected");
        };
        assert!(!children["net.example:childmod"].is_enabled());

        // Typed write-back keeps unknown keys and order.
        let mut c = c;
        c.set_mod_configurations(&c.mod_configurations());
        c.set_java_config("cgn-main-1.20.1", &java);
        c.update_cgn_auth_account("6c9e0b1e", "Nick", "eyJ")
            .unwrap();
        c.save().unwrap();
        assert_eq!(env.file(), SAMPLE);
    }

    #[test]
    fn validate_key_set_adds_missing_keys_and_keeps_extras() {
        let env = Env::new();
        env.write(
            r#"{"settings":{"game":{"resWidth":"abc","fullscreen":"yes","extra":1}},"selectedServer":null,"custom":{"a":1},"javaConfig":{"s":null}}"#,
        );
        let c = env.load();
        let doc = c.document();
        let keys: Vec<_> = doc.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "settings",
                "selectedServer",
                "custom",
                "javaConfig",
                "clientToken",
                "selectedAccount",
                "authenticationDatabase",
                "modConfigurations"
            ]
        );
        let game: Vec<_> = doc["settings"]["game"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            game,
            [
                "resWidth",
                "fullscreen",
                "extra",
                "resHeight",
                "autoConnect",
                "launchDetached"
            ]
        );
        assert_eq!(doc["settings"]["game"]["resWidth"], "abc");
        assert_eq!(doc["settings"]["game"]["fullscreen"], "yes");
        assert_eq!(doc["selectedServer"], Value::Null);
        assert_eq!(
            doc["settings"]["launcher"]["dataDirectory"],
            env.data().to_string_lossy().as_ref()
        );
        // javaConfig is not descended into; a null entry counts as present.
        assert_eq!(doc["javaConfig"]["s"], Value::Null);
        let mut c = c;
        c.ensure_java_config("s", 17, None);
        assert_eq!(c.document()["javaConfig"]["s"], Value::Null);
        // Lenient typed getters.
        assert_eq!(c.game_width(), 1280);
        assert!(!c.fullscreen());
    }

    #[test]
    fn wrong_container_types_are_reset() {
        let env = Env::new();
        env.write(r#"{"settings":null,"authenticationDatabase":5,"modConfigurations":{}}"#);
        let c = env.load();
        assert_eq!(c.game_width(), 1280);
        assert!(c.document()["authenticationDatabase"].is_object());
        assert!(c.document()["modConfigurations"].is_array());
    }

    #[test]
    fn corrupt_file_is_reset_and_backed_up() {
        for text in ["{not json", "", "[]", "5"] {
            let env = Env::new();
            env.write(text);
            let c = env.load();
            assert!(c.account().is_none());
            assert!(env.file().starts_with("{\n    \"settings\""));
            let backup = std::fs::read_to_string(env.launcher().join("config.json.bak")).unwrap();
            assert_eq!(backup, text);
        }
    }

    #[test]
    fn bom_is_accepted() {
        let env = Env::new();
        env.write(&format!("\u{feff}{SAMPLE}"));
        let c = env.load();
        assert_eq!(c.client_token().as_deref(), Some("2f1c"));
        assert_eq!(env.file(), SAMPLE);
    }

    #[test]
    fn legacy_config_is_moved() {
        let env = Env::new();
        std::fs::create_dir_all(env.data()).unwrap();
        std::fs::write(env.legacy(), SAMPLE).unwrap();
        let c = env.load();
        assert!(!env.legacy().exists());
        assert_eq!(c.client_token().as_deref(), Some("2f1c"));
        assert_eq!(env.file(), SAMPLE);
    }

    #[test]
    fn remove_account_reselects_and_resets_client_token() {
        let env = Env::new();
        let mut c = env.load();
        c.add_cgn_account("a", "t1", "A");
        c.add_cgn_account(" b ", "t2", " B ");
        c.set_client_token(Some("ct"));
        assert_eq!(c.selected_account_key().as_deref(), Some(" b "));
        let b = c.account().unwrap();
        assert_eq!(
            (
                b.uuid.as_str(),
                b.username.as_str(),
                b.display_name.as_str()
            ),
            ("b", "B", "B")
        );

        assert!(!c.remove_auth_account("missing"));
        assert!(c.remove_auth_account(" b "));
        assert_eq!(c.selected_account_key().as_deref(), Some("a"));
        assert_eq!(c.client_token().as_deref(), Some("ct"));
        assert!(c.remove_auth_account("a"));
        assert_eq!(c.selected_account_key(), None);
        assert_eq!(c.client_token(), None);

        assert!(c.set_selected_account("x").is_none());
        assert!(c.update_cgn_auth_account("x", "n", "t").is_none());
    }

    #[test]
    fn set_mod_configuration_replaces_by_argument_id() {
        let env = Env::new();
        let mut c = env.load();
        let cfg = |id: &str| ModConfiguration {
            id: id.into(),
            mods: ModMap::new(),
        };
        c.set_mod_configuration("a", &cfg("a"));
        c.set_mod_configuration("b", &cfg("b"));
        c.set_mod_configuration("a", &cfg("c"));
        let ids: Vec<_> = c.mod_configurations().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["c", "b"]);
    }

    #[test]
    fn mod_enabled_rules() {
        assert!(is_mod_enabled(None, None));
        assert!(!is_mod_enabled(None, Some(false)));
        assert!(!is_mod_enabled(
            Some(&ModSetting::Enabled(false)),
            Some(true)
        ));
        let nested = ModSetting::Nested {
            value: None,
            mods: ModMap::new(),
        };
        assert!(is_mod_enabled(Some(&nested), Some(false)));
    }

    #[test]
    fn java_defaults_and_ram_helpers() {
        assert_eq!(resolve_selected_ram(Some(3000), 0), "3000M");
        assert_eq!(resolve_selected_ram(None, 8 * GIB), "4G");
        assert_eq!(resolve_selected_ram(None, 6 * GIB), "3G");
        assert_eq!(resolve_selected_ram(None, 4 * GIB), "2G");
        assert_eq!(absolute_min_ram(Some(2048), 0), 2.0);
        assert_eq!(absolute_min_ram(None, 6 * GIB), 3.0);
        assert_eq!(absolute_min_ram(None, 4 * GIB), 2.0);
        assert_eq!(absolute_max_ram(8 * GIB), 6.0);
        assert_eq!(absolute_max_ram(32 * GIB), 26.0);
        assert_eq!(ram_to_gib("3584M"), Some(3.5));
        assert_eq!(ram_to_gib("4G"), Some(4.0));
        assert_eq!(gib_to_ram(3.5), "3584M");
        assert_eq!(gib_to_ram(4.0), "4G");
        assert_eq!(parse_jvm_options("  -Xa   -Xb "), ["-Xa", "-Xb"]);
        assert!(parse_jvm_options("   ").is_empty());

        let env = Env::new();
        let mut c = env.load();
        c.ensure_java_config("old", 8, Some(1024));
        let java = c.java_config("old").unwrap();
        assert_eq!(java.min_ram, "1024M");
        assert_eq!(java.jvm_options, CMS_JVM_OPTIONS);
        c.set_min_ram("old", "2G");
        c.ensure_java_config("old", 17, None);
        assert_eq!(c.min_ram("old").as_deref(), Some("2G"));
    }
}
