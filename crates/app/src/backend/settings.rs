//! Settings view-model: config to [`SettingsState`] and back. Pure, except
//! for the shaderpack files and the Java probe (kept apart).

use std::path::Path;

use cgnml_core::config::{
    self, Config, ModSetting, absolute_max_ram, absolute_min_ram, gib_to_ram, parse_jvm_options,
    ram_to_gib,
};
use cgnml_core::distribution::{Distribution, Module, Server};
use cgnml_core::java::{ensure_java_dir_is_root, validate_selected_jvm};
use cgnml_core::mods::shaderpacks::{self, SHADER_OFF};

use crate::ui::model::*;

const GIB: f64 = (1u64 << 30) as f64;

/// Host memory in bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

impl Memory {
    pub fn read() -> Self {
        let total = config::total_memory();
        let available = match sysinfo::System::new() {
            Ok(mut sys) => {
                sys.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
                sys.available_memory()
            }
            Err(_) => 0,
        };
        Self { total, available }
    }
}

/// Documentation URL for the JVM options of a Java major.
pub fn java_options_url(major: u32) -> String {
    match major {
        12.. => format!(
            "https://docs.oracle.com/en/java/javase/{major}/docs/specs/man/java.html#extra-options-for-java"
        ),
        11 => "https://docs.oracle.com/en/java/javase/11/tools/java.html#GUID-3B1CE181-CD30-4178-9602-230B800D4FAE"
            .to_owned(),
        9 | 10 => format!("https://docs.oracle.com/javase/{major}/tools/java.htm"),
        _ => {
            let os = if cfg!(windows) { "windows" } else { "unix" };
            format!("https://docs.oracle.com/javase/{major}/docs/technotes/tools/{os}/java.html")
        }
    }
}

fn mod_entry(module: &Module, settings: Option<&config::ModMap>) -> Option<ModEntry> {
    let id = module.versionless_identifier()?;
    let required = !module.required.is_optional();
    let setting = settings.and_then(|m| m.get(&id));
    let enabled = required || config::is_mod_enabled(setting, Some(module.required.def));
    let sub_settings = match setting {
        Some(ModSetting::Nested { mods, .. }) => Some(mods),
        _ => None,
    };
    let children = module
        .sub_modules
        .iter()
        .filter(|m| m.module_type.is_mod_type())
        .filter_map(|m| mod_entry(m, sub_settings))
        .collect();
    let origin = module.modrinth.as_ref();
    let maven_version = module
        .maven
        .as_ref()
        .and_then(|m| m.version.clone())
        .unwrap_or_default();
    Some(ModEntry {
        id,
        // The resolved origin carries the real title and version.
        name: origin
            .filter(|o| !o.title.is_empty())
            .map_or_else(|| module.name.clone(), |o| o.title.clone()),
        version: origin
            .filter(|o| !o.version_number.is_empty())
            .map_or(maven_version, |o| o.version_number.clone()),
        enabled,
        required,
        children,
        project_id: origin.map(|o| o.project_id.clone()),
        icon_url: origin.and_then(|o| o.icon_url.clone()),
        dependency: origin.is_some_and(|o| o.dependency),
    })
}

/// Required and optional mod lists of a server (`parseModulesForUI`).
pub fn mod_lists(
    server: &Server,
    settings: Option<&config::ModMap>,
) -> (Vec<ModEntry>, Vec<ModEntry>) {
    let (mut required, mut optional) = (Vec::new(), Vec::new());
    for entry in server
        .modules
        .iter()
        .filter(|m| m.module_type.is_mod_type())
        .filter_map(|m| mod_entry(m, settings))
    {
        if entry.required {
            required.push(entry);
        } else {
            optional.push(entry);
        }
    }
    let required = dedupe(required);
    let optional = dedupe(optional)
        .into_iter()
        .filter(|o| !required.iter().any(|r| same_mod(r, o)))
        .collect();
    (required, optional)
}

fn same_mod(a: &ModEntry, b: &ModEntry) -> bool {
    a.id == b.id || (a.project_id.is_some() && a.project_id == b.project_id)
}

/// One entry per mod, in first-seen order. When a mod appears twice (a
/// declared module and a resolver dependency, or a hand-written copy), the
/// entry from the Modrinth origin wins: it has the icon and title.
fn dedupe(list: Vec<ModEntry>) -> Vec<ModEntry> {
    let mut out: Vec<ModEntry> = Vec::with_capacity(list.len());
    for entry in list {
        match out.iter().position(|e| same_mod(e, &entry)) {
            Some(i) if out[i].project_id.is_none() && entry.project_id.is_some() => {
                out[i] = entry;
            }
            Some(_) => {}
            None => out.push(entry),
        }
    }
    out
}

/// Writes the toggles of `entries` into `map`. Required mods keep their
/// stored value; only their children are visited.
pub fn apply_mod_toggles(map: &mut config::ModMap, entries: &[ModEntry]) {
    for entry in entries {
        match map.get_mut(&entry.id) {
            Some(ModSetting::Enabled(v)) if !entry.required => *v = entry.enabled,
            Some(ModSetting::Nested { value, mods }) => {
                if !entry.required {
                    *value = Some(entry.enabled);
                }
                apply_mod_toggles(mods, &entry.children);
            }
            _ => {}
        }
    }
}

/// Brings the config in line with a freshly loaded index (`onDistroRefresh`
/// and the selected-server default of `uibinder`): mod choices, Java
/// settings for every server, and a valid selected server. Returns the
/// selected server id. The caller saves.
pub fn sync_with_distribution(config: &mut Config, distribution: &Distribution) -> Option<String> {
    cgnml_core::mods::sync_config(config, distribution);
    for server in &distribution.servers {
        let ram = server
            .java_options
            .as_ref()
            .and_then(|o| o.ram.as_ref())
            .and_then(|r| r.recommended);
        config.ensure_java_config(
            &server.id,
            server.effective_java_options.suggested_major,
            ram,
        );
    }
    let current = config.selected_server();
    if current
        .as_deref()
        .is_some_and(|id| distribution.server_by_id(id).is_some())
    {
        return current;
    }
    let main = distribution.main_server().map(|s| s.id.clone());
    config.set_selected_server(main.as_deref());
    main
}

/// `<instances>/<serverId>`.
pub fn instance_dir(config: &Config, server_id: &str) -> std::path::PathBuf {
    config.instance_directory().join(server_id)
}

/// Shaderpack list and selection from disk.
pub fn shaderpack_state(inst_dir: &Path) -> ShaderpackState {
    let options = shaderpacks::scan_for_shaderpacks(inst_dir)
        .into_iter()
        .filter(|p| p.full_name != SHADER_OFF)
        .map(|p| p.full_name)
        .collect();
    let selected = shaderpacks::get_enabled_shaderpack(inst_dir)
        .ok()
        .filter(|s| s != SHADER_OFF);
    ShaderpackState { options, selected }
}

/// Builds the settings for `server_id`. `exec_info` is left at `None`:
/// probing Java is async, see [`probe_java`].
pub fn build(
    config: &Config,
    distribution: &Distribution,
    server_id: &str,
    memory: Memory,
    shaders: ShaderpackState,
) -> SettingsState {
    let accounts = config
        .auth_accounts()
        .into_iter()
        .map(|(key, a)| AccountInfo {
            uuid: if a.uuid.is_empty() { key } else { a.uuid },
            display_name: a.display_name,
            user_login: a.user_login,
        })
        .collect();
    let server = distribution.server_by_id(server_id);
    let (required_mods, optional_mods) = server.map_or_else(Default::default, |s| {
        let configured = config.mod_configuration(server_id);
        mod_lists(s, configured.as_ref().map(|c| &c.mods))
    });

    let range_min = absolute_min_ram(
        server
            .and_then(|s| s.java_options.as_ref())
            .and_then(|o| o.ram.as_ref())
            .and_then(|r| r.minimum),
        memory.total,
    );
    let range_max = absolute_max_ram(memory.total).max(range_min);
    let java_config = config.java_config(server_id);
    let gib = |ram: Option<&str>, default: f64| {
        ram.and_then(ram_to_gib)
            .unwrap_or(default)
            .clamp(range_min, range_max)
    };
    let major = server.map_or(0, |s| s.effective_java_options.suggested_major);
    let java = JavaState {
        min_ram: gib(java_config.as_ref().map(|c| c.min_ram.as_str()), range_min) as f32,
        max_ram: gib(java_config.as_ref().map(|c| c.max_ram.as_str()), range_min) as f32,
        range_min: range_min as f32,
        range_max: range_max as f32,
        total_gb: ((memory.total as f64 - GIB).max(0.0) / GIB) as f32,
        available_gb: (memory.available as f64 / GIB) as f32,
        executable: java_config
            .as_ref()
            .and_then(|c| c.executable.clone())
            .unwrap_or_default(),
        exec_info: JavaExecInfo::None,
        jvm_options: java_config
            .as_ref()
            .map(|c| c.jvm_options.join(" "))
            .unwrap_or_default(),
        major,
        path_suffix: if cfg!(windows) {
            "bin\\javaw.exe"
        } else {
            "bin/java"
        }
        .into(),
        options_url: java_options_url(major),
    };

    SettingsState {
        accounts,
        profiles: Vec::new(),
        game: GameState {
            width: config.game_width().to_string(),
            height: config.game_height().to_string(),
            fullscreen: config.fullscreen(),
            auto_connect: config.auto_connect(),
        },
        required_mods,
        optional_mods,
        shaders,
        java,
        launcher: LauncherSettings {
            app_version: cgnml_core::VERSION.to_owned(),
            prerelease: cgnml_core::VERSION.contains('-'),
            data_dir: config.data_directory().display().to_string(),
        },
    }
}

/// Stores `state` into `config` for `server_id` (the caller saves).
pub fn apply(config: &mut Config, server_id: &str, state: &SettingsState) {
    if let Some(w) = parse_dimension(&state.game.width) {
        config.set_game_width(i64::from(w));
    }
    if let Some(h) = parse_dimension(&state.game.height) {
        config.set_game_height(i64::from(h));
    }
    config.set_fullscreen(state.game.fullscreen);
    config.set_auto_connect(state.game.auto_connect);
    config.set_allow_prerelease(state.launcher.prerelease);
    let dir = state.launcher.data_dir.trim();
    if !dir.is_empty() && Path::new(dir) != config.data_directory() {
        config.set_data_directory(dir);
    }

    if config.java_config(server_id).is_some() {
        config.set_min_ram(server_id, &gib_to_ram(f64::from(state.java.min_ram)));
        config.set_max_ram(server_id, &gib_to_ram(f64::from(state.java.max_ram)));
        let exec = state.java.executable.trim();
        config.set_java_executable(server_id, (!exec.is_empty()).then_some(exec));
        config.set_jvm_options(server_id, &parse_jvm_options(&state.java.jvm_options));
    }

    if let Some(mut mc) = config.mod_configuration(server_id) {
        apply_mod_toggles(&mut mc.mods, &state.required_mods);
        apply_mod_toggles(&mut mc.mods, &state.optional_mods);
        config.set_mod_configuration(server_id, &mc);
    }
}

/// Saves the shaderpack choice into the instance.
pub fn save_shaderpack(inst_dir: &Path, selected: Option<&str>) -> std::io::Result<()> {
    shaderpacks::set_enabled_shaderpack(inst_dir, selected.unwrap_or(SHADER_OFF))
}

/// Checks a Java executable against the server's supported range.
pub async fn probe_java(executable: &str, supported: &str) -> JavaExecInfo {
    if executable.trim().is_empty() {
        return JavaExecInfo::None;
    }
    let root = ensure_java_dir_is_root(
        executable,
        cgnml_core::distribution::platform::current_platform(),
    );
    match validate_selected_jvm(&root, supported).await {
        Some(details) => JavaExecInfo::Valid {
            version: details.semver_str(),
            vendor: details.vendor,
        },
        None => JavaExecInfo::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn distro() -> Distribution {
        let opt = |def: bool| json!({"value": false, "def": def});
        let raw = json!({"servers": [{
        "id": "s", "address": "h", "name": "S", "minecraftVersion": "1.20.1",
        "javaOptions": {"suggestedMajor": 17, "supported": ">=17"},
        "modules": [
            {"id": "net.forge:forge:1.0", "name": "Forge", "type": "ForgeHosted",
             "artifact": {"url": "u"}},
            {"id": "a:req:1.0", "name": "Req", "type": "ForgeMod", "artifact": {"url": "u"},
             "required": {"value": true}},
            {"id": "a:b:2.0", "name": "B", "type": "ForgeMod", "required": opt(false),
             "artifact": {"url": "u"},
             "subModules": [{"id": "a:c:1.1", "name": "C", "type": "ForgeMod",
                "required": opt(true), "artifact": {"url": "u"}}]}
        ]}]});
        Distribution::from_value(raw, Path::new("/c"), Path::new("/i")).unwrap()
    }

    fn config() -> Config {
        let mut c = Config::from_document(Default::default(), Path::new("/l"), Path::new("/d"));
        let d = distro();
        c.ensure_java_config("s", 17, Some(4096));
        cgnml_core::mods::sync_config(&mut c, &d);
        c
    }

    #[test]
    fn options_url_by_major() {
        assert!(java_options_url(17).contains("/javase/17/docs/specs/man/java.html"));
        assert!(java_options_url(11).contains("GUID-3B1CE181"));
        assert_eq!(
            java_options_url(9),
            "https://docs.oracle.com/javase/9/tools/java.htm"
        );
        assert!(java_options_url(8).contains("/javase/8/docs/technotes/tools/"));
    }

    #[test]
    fn mods_are_split_into_required_and_optional() {
        let d = distro();
        let c = config();
        let mc = c.mod_configuration("s");
        let (req, opt) = mod_lists(d.server_by_id("s").unwrap(), mc.as_ref().map(|m| &m.mods));
        assert_eq!(req.len(), 1);
        assert_eq!(req[0].id, "a:req");
        assert!(req[0].enabled && req[0].required);
        assert_eq!(opt.len(), 1);
        assert_eq!(opt[0].id, "a:b");
        assert!(!opt[0].enabled);
        assert_eq!(opt[0].version, "2.0");
        assert_eq!(opt[0].children.len(), 1);
        assert!(opt[0].children[0].enabled);
    }

    #[test]
    fn required_mods_are_listed_once() {
        let origin = |slug: &str, title: &str, dep: bool| {
            json!({"projectId": format!("P{slug}"), "versionId": "v", "slug": slug,
                   "title": title, "versionNumber": "1.2.3", "fileName": "f.jar",
                   "sha512": "ab", "size": 1, "dependency": dep,
                   "iconUrl": "https://cdn.modrinth.com/i.png"})
        };
        let art = json!({"url": "u"});
        let raw = json!({"servers": [{
        "id": "s", "address": "h", "name": "S", "minecraftVersion": "1.20.1",
        "javaOptions": {"suggestedMajor": 17, "supported": ">=17"},
        "modules": [
            {"id": "maven.modrinth:sodium:0.5.0", "name": "sodium-hand", "type": "FabricMod",
             "artifact": art},
            {"id": "maven.modrinth:sodium:0.5.0", "name": "sodium-raw", "type": "FabricMod",
             "artifact": art, "modrinth": {"project": "sodium"},
             "modrinthResolved": origin("sodium", "Sodium", false)},
            {"id": "maven.modrinth:lib:1.0.0", "name": "lib-raw", "type": "FabricMod",
             "artifact": art, "modrinthResolved": origin("lib", "Lib", true)},
            {"id": "maven.modrinth:lib:1.0.0", "name": "lib-raw", "type": "FabricMod",
             "artifact": art, "required": {"value": false, "def": true},
             "modrinthResolved": origin("lib", "Lib", true)},
            {"id": "a:hand:1.0", "name": "Hand", "type": "FabricMod", "artifact": art}
        ]}]});
        let d = Distribution::from_value(raw, Path::new("/c"), Path::new("/i")).unwrap();
        let (req, opt) = mod_lists(d.server_by_id("s").unwrap(), None);
        let names: Vec<_> = req.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Sodium", "Lib", "Hand"]);
        assert_eq!(req[0].version, "1.2.3");
        assert!(req[0].icon_url.is_some());
        assert!(req[1].dependency && !req[0].dependency);
        assert_eq!(req[2].project_id, None);
        assert!(
            opt.is_empty(),
            "required mods never repeat in the optional list"
        );
    }

    #[test]
    fn apply_roundtrips_toggles_and_java() {
        let d = distro();
        let mut c = config();
        let mut state = build(
            &c,
            &d,
            "s",
            Memory {
                total: 16 << 30,
                available: 8 << 30,
            },
            Default::default(),
        );
        assert_eq!(state.game.width, "1280");
        assert_eq!(state.java.major, 17);
        assert_eq!(state.java.max_ram, 4.0);
        assert!(state.java.range_max >= state.java.range_min);

        state.optional_mods[0].enabled = true;
        state.optional_mods[0].children[0].enabled = false;
        state.game.width = "1920".into();
        state.game.height = "bad".into();
        state.game.fullscreen = true;
        state.java.max_ram = 6.5;
        state.java.executable = " /opt/jdk/bin/java ".into();
        state.java.jvm_options = "-Xss1M  -Dx=1".into();
        apply(&mut c, "s", &state);

        let again = build(
            &c,
            &d,
            "s",
            Memory {
                total: 16 << 30,
                available: 0,
            },
            Default::default(),
        );
        assert!(again.optional_mods[0].enabled);
        assert!(!again.optional_mods[0].children[0].enabled);
        assert_eq!(again.game.width, "1920");
        assert_eq!(again.game.height, "720", "invalid height is kept");
        assert!(again.game.fullscreen);
        assert_eq!(again.java.max_ram, 6.5);
        assert_eq!(again.java.executable, "/opt/jdk/bin/java");
        assert_eq!(again.java.jvm_options, "-Xss1M -Dx=1");
    }

    #[test]
    fn startup_sync_picks_the_main_server() {
        let d = distro();
        let mut c = Config::from_document(Default::default(), Path::new("/l"), Path::new("/d"));
        c.set_selected_server(Some("gone"));
        assert_eq!(sync_with_distribution(&mut c, &d).as_deref(), Some("s"));
        assert_eq!(c.selected_server().as_deref(), Some("s"));
        assert!(c.java_config("s").is_some());
        assert!(c.mod_configuration("s").is_some());
        c.set_selected_server(Some("s"));
        assert_eq!(sync_with_distribution(&mut c, &d).as_deref(), Some("s"));
    }

    #[test]
    fn accounts_listed() {
        let d = distro();
        let mut c = config();
        c.add_cgn_account("uuid-1", "tok", "Notch");
        let s = build(&c, &d, "s", Memory::default(), Default::default());
        assert_eq!(s.accounts.len(), 1);
        assert_eq!(s.accounts[0].display_name, "Notch");
    }

    #[test]
    fn shaderpacks_scan_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let inst: PathBuf = dir.path().join("s");
        std::fs::create_dir_all(inst.join("shaderpacks")).unwrap();
        std::fs::write(inst.join("shaderpacks/BSL.zip"), b"x").unwrap();
        std::fs::write(inst.join("shaderpacks/readme.txt"), b"x").unwrap();
        let st = shaderpack_state(&inst);
        assert_eq!(st.options, vec!["BSL.zip".to_owned()]);
        assert_eq!(st.selected, None);
        save_shaderpack(&inst, Some("BSL.zip")).unwrap();
        assert_eq!(shaderpack_state(&inst).selected.as_deref(), Some("BSL.zip"));
        save_shaderpack(&inst, None).unwrap();
        assert_eq!(shaderpack_state(&inst).selected, None);
    }
}
