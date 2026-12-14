//! JVM and game arguments.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::{NoExpand, Regex};
use serde_json::Value;

use super::LaunchContext;
use super::classpath::{NativeJob, resolve_mojang_libraries};
use super::mods::{ModSelection, lte_minor_version, resolve_server_libraries};
use crate::distribution::ModuleType;
use crate::distribution::platform::{mc_version_at_least, mojang_os_for};
use crate::endpoints::authlib_injector_url;

/// `${…}` placeholder: greedy up to the last `}`, first match only.
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{*(.*)\}").unwrap());

pub const LAUNCHER_NAME: &str = "CraftGameLauncher";
const LITELOADER_TWEAKER: &str = "com.mumfrey.liteloader.launch.LiteLoaderTweaker";

/// Arguments plus the native jars the classpath step found.
#[derive(Debug, Default)]
pub(super) struct BuiltArgs {
    pub args: Vec<String>,
    pub natives: Vec<NativeJob>,
    /// Where the natives go: the temp natives dir, or a subfolder of it
    /// named by the `-Djava.library.path` argument.
    pub natives_dir: PathBuf,
}

/// Classpath separator: `;` on Windows, `:` elsewhere.
pub fn classpath_separator(platform: &str) -> &'static str {
    if platform == "win32" { ";" } else { ":" }
}

/// Arguments that mask the next value in logs.
const SECRET_FLAGS: [&str; 3] = ["--accessToken", "--clientId", "--xuid"];

/// Copy of `args` with the values after `--accessToken`, `--clientId` and
/// `--xuid` replaced by `***`, for logging.
pub fn redact_launch_arguments(args: &[String]) -> Vec<String> {
    let mut out = args.to_vec();
    for i in 0..args.len().saturating_sub(1) {
        if SECRET_FLAGS.contains(&args[i].as_str()) {
            out[i + 1] = "***".into();
        }
    }
    out
}

/// Auto-connect arguments: quick play on 1.20+, `--server/--port` before.
pub fn auto_connect_args(ctx: &LaunchContext) -> Vec<String> {
    if !(ctx.game.auto_connect && ctx.server.autoconnect) {
        return Vec::new();
    }
    let (host, port) = (&ctx.server.hostname, ctx.server.port);
    if mc_version_at_least("1.20", &ctx.server.minecraft_version) {
        vec!["--quickPlayMultiplayer".into(), format!("{host}:{port}")]
    } else {
        vec![
            "--server".into(),
            host.clone(),
            "--port".into(),
            port.to_string(),
        ]
    }
}

/// authlib-injector jars checked in order; the first existing one is used.
pub fn authlib_injector_candidates(data_dir: &Path) -> [PathBuf; 2] {
    let base = data_dir
        .join("common")
        .join("libraries")
        .join("net")
        .join("authlib");
    [
        base.join("authlib-injector-1.2.5")
            .join("undefined")
            .join("authlib-injector-1.2.5-undefined.jar"),
        base.join("authlib-injector")
            .join("undefined")
            .join("authlib-injector-undefined.jar"),
    ]
}

fn api_properties(injector: &str) -> [String; 5] {
    [
        "-Dminecraft.api.env=custom".into(),
        format!("-Dminecraft.api.auth.host={injector}/authserver"),
        format!("-Dminecraft.api.account.host={injector}/api"),
        format!("-Dminecraft.api.session.host={injector}/sessionserver"),
        format!("-Dminecraft.api.services.host={injector}/minecraftservices"),
    ]
}

struct Builder<'a> {
    ctx: &'a LaunchContext,
    mods: &'a ModSelection,
    lite_loader: Option<&'a Path>,
    fabric: bool,
    natives: Vec<NativeJob>,
    natives_dir: PathBuf,
}

impl<'a> Builder<'a> {
    fn common_dir(&self) -> PathBuf {
        self.ctx.common_dir()
    }

    fn user_type(&self) -> &'static str {
        if self.ctx.account.kind == "microsoft" {
            "msa"
        } else {
            "mojang"
        }
    }

    fn ram_and_options(&self, out: &mut Vec<String>) {
        if self.ctx.platform == "darwin" {
            out.push(format!("-Xdock:name={LAUNCHER_NAME}"));
            if let Some(icon) = &self.ctx.dock_icon {
                out.push(format!("-Xdock:icon={}", icon.display()));
            }
        }
        out.push(format!("-Xmx{}", self.ctx.java.max_ram));
        out.push(format!("-Xms{}", self.ctx.java.min_ram));
        out.extend(self.ctx.java.jvm_options.iter().cloned());
    }

    /// `classpathArg`: version jar (before 1.17 or with Fabric), LiteLoader,
    /// then Mojang libraries overridden or extended by server libraries.
    fn classpath(&mut self, natives_dir: &Path) -> Vec<String> {
        self.natives_dir = natives_dir.to_path_buf();
        let ctx = self.ctx;
        let mut cp = Vec::new();
        if !mc_version_at_least("1.17", &ctx.server.minecraft_version) || self.fabric {
            let id = &ctx.vanilla.id;
            cp.push(
                self.common_dir()
                    .join("versions")
                    .join(id)
                    .join(format!("{id}.jar")),
            );
        }
        if let Some(ll) = self.lite_loader {
            cp.push(ll.to_path_buf());
        }
        let lib_dir = ctx.lib_dir();
        let (mut libs, natives) = resolve_mojang_libraries(
            &ctx.vanilla.libraries,
            &lib_dir,
            mojang_os_for(&ctx.platform),
            &ctx.arch,
        );
        self.natives = natives;
        let all_mods: Vec<_> = self
            .mods
            .f_mods
            .iter()
            .chain(&self.mods.l_mods)
            .cloned()
            .collect();
        let server: IndexMap<String, PathBuf> =
            resolve_server_libraries(&ctx.server.modules, &all_mods);
        for (k, v) in server {
            libs.insert(k, v);
        }
        cp.extend(libs.into_values());
        cp.iter().map(|p| p.display().to_string()).collect()
    }

    /// Value for a whole-item placeholder shared by both argument styles.
    fn common_value(&self, id: &str) -> Option<String> {
        let ctx = self.ctx;
        Some(match id {
            "auth_player_name" => ctx.account.display_name.trim().to_owned(),
            "version_name" => ctx.server.id.clone(),
            "game_directory" => ctx.game_dir().display().to_string(),
            "assets_root" => self.common_dir().join("assets").display().to_string(),
            "assets_index_name" => ctx.vanilla.assets.clone(),
            "auth_uuid" => ctx.account.uuid.trim().to_owned(),
            "auth_access_token" => ctx.account.access_token.clone(),
            "user_type" => self.user_type().to_owned(),
            "version_type" => ctx.vanilla.kind.clone(),
            _ => return None,
        })
    }

    fn display_args(&self) -> Vec<String> {
        if self.ctx.game.fullscreen {
            vec!["--fullscreen".into(), "true".into()]
        } else {
            vec![
                "--width".into(),
                self.ctx.game.res_width.to_string(),
                "--height".into(),
                self.ctx.game.res_height.to_string(),
            ]
        }
    }

    /// Arguments for Minecraft before 1.13 (`minecraftArguments`).
    ///
    /// No authlib-injector agent is added in this branch.
    fn legacy(&mut self) -> Vec<String> {
        let ctx = self.ctx;
        let native_dir = ctx.native_dir.clone();
        let mut args = vec![
            "-cp".into(),
            self.classpath(&native_dir)
                .join(classpath_separator(&ctx.platform)),
        ];
        self.ram_and_options(&mut args);
        args.push(format!("-Djava.library.path={}", native_dir.display()));
        args.push(ctx.mod_loader.main_class.clone());

        let raw = ctx
            .mod_loader
            .minecraft_arguments
            .clone()
            .unwrap_or_default();
        let mut mc: Vec<String> = raw.split(' ').map(str::to_owned).collect();
        for item in &mut mc {
            let Some(id) = placeholder(item) else {
                continue;
            };
            let value = match id.as_str() {
                "user_properties" => Some("{}".to_owned()),
                other => self.common_value(other),
            };
            if let Some(v) = value {
                *item = v;
            }
        }
        mc.extend(auto_connect_args(ctx));
        mc.extend(self.display_args());
        mc.push("--modListFile".into());
        if lte_minor_version(&ctx.mod_loader.id, 9) {
            mc.push("forgeModList.json".into());
        } else {
            mc.push(format!("absolute:{}", ctx.forge_mod_list_json().display()));
        }
        if self.lite_loader.is_some() {
            mc.push("--modRepo".into());
            mc.push(ctx.liteloader_mod_list_json().display().to_string());
            mc.splice(
                0..0,
                ["--tweakClass".to_string(), LITELOADER_TWEAKER.to_string()],
            );
        }
        args.extend(mc);
        args
    }

    /// Arguments for Minecraft 1.13+ (`arguments.jvm` / `arguments.game`).
    fn modern(&mut self) -> Vec<String> {
        let ctx = self.ctx;
        let sep = classpath_separator(&ctx.platform);
        let lib_dir = ctx.lib_dir().display().to_string();
        let mut items: Vec<Option<Value>> = Vec::new();
        let vanilla_args = ctx.vanilla.arguments.clone().unwrap_or_default();
        items.extend(vanilla_args.jvm.into_iter().map(Some));
        if let Some(loader) = &ctx.mod_loader.arguments {
            for v in loader.jvm.iter().filter_map(Value::as_str) {
                let v = v
                    .replace("${library_directory}", &lib_dir)
                    .replace("${classpath_separator}", sep)
                    .replace("${version_name}", &ctx.mod_loader.id);
                items.push(Some(Value::String(v)));
            }
        }
        // An account without a host never gets here: its session check
        // fails first and asks to sign in again.
        let injector = ctx.account.auth_host().map(authlib_injector_url);
        let mut head = Vec::new();
        self.ram_and_options(&mut head);
        if let Some(injector) = &injector {
            if let Some(jar) = authlib_injector_candidates(&ctx.data_dir)
                .into_iter()
                .find(|p| p.exists())
            {
                head.push(format!("-javaagent:{}={injector}", jar.display()));
            }
            head.extend(api_properties(injector));
        }
        head.push(ctx.mod_loader.main_class.clone());
        items.extend(head.into_iter().map(|s| Some(Value::String(s))));
        items.extend(vanilla_args.game.into_iter().map(Some));

        let mojang_os = mojang_os_for(&ctx.platform);
        let mut natives_extract = ctx.native_dir.clone();
        let mut i = 0;
        while i < items.len() {
            match items[i].take() {
                Some(Value::Object(obj)) => {
                    if let Some(values) = evaluate_rule_object(&obj, mojang_os, ctx.game.fullscreen)
                    {
                        let values: Vec<Option<Value>> =
                            values.into_iter().map(|s| Some(Value::String(s))).collect();
                        items.splice(i..=i, values);
                        continue; // re-process the inserted values
                    }
                }
                Some(Value::String(s)) => {
                    let s = self.substitute_modern(s, &mut natives_extract);
                    items[i] = Some(Value::String(s));
                }
                other => items[i] = other,
            }
            i += 1;
        }

        let mut args: Vec<String> = items
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        args.extend(auto_connect_args(ctx));
        if let Some(loader) = &ctx.mod_loader.arguments {
            args.extend(
                loader
                    .game
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        args.retain(|a| !a.starts_with("--sun-misc-"));
        args
    }

    /// Placeholder substitution for one 1.13+ argument.
    ///
    /// `${clientid}` and `${auth_xuid}` become empty strings
    /// instead of reaching the game literally. Other unknown placeholders
    /// stay unchanged.
    fn substitute_modern(&mut self, item: String, natives_extract: &mut PathBuf) -> String {
        let Some(id) = placeholder(&item) else {
            return item;
        };
        if let Some(v) = self.common_value(&id) {
            return v;
        }
        let ctx = self.ctx;
        let replace = |value: &str| PLACEHOLDER.replace(&item, NoExpand(value)).into_owned();
        match id.as_str() {
            "resolution_width" => ctx.game.res_width.to_string(),
            "resolution_height" => ctx.game.res_height.to_string(),
            "clientid" | "auth_xuid" => String::new(),
            "natives_directory" => {
                if item.starts_with("-Djava.library.path=") {
                    let rest = item.rsplit_once('}').map_or("", |(_, r)| r);
                    *natives_extract = natives_subdir(&ctx.native_dir, rest);
                }
                replace(&ctx.native_dir.display().to_string())
            }
            "launcher_name" => replace(LAUNCHER_NAME),
            "launcher_version" => replace(&ctx.launcher_version),
            "classpath" => {
                let hint = natives_extract.clone();
                self.classpath(&hint)
                    .join(classpath_separator(&ctx.platform))
            }
            _ => item,
        }
    }
}

/// Joins like `path.join(base, rest)`: a leading separator in `rest`
/// (`${natives_directory}/java` of 26.x) must not replace `base`, which
/// `Path::join` does (`/java` on Unix, `C:\java` on Windows).
fn natives_subdir(base: &Path, rest: &str) -> PathBuf {
    let rest = rest.trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        base.to_path_buf()
    } else {
        base.join(rest)
    }
}

/// Identifier of the first `${…}` placeholder in `item`.
fn placeholder(item: &str) -> Option<String> {
    PLACEHOLDER.captures(item).map(|c| c[1].to_owned())
}

/// Evaluates a rule object; `Some(values)` when every rule passed.
///
/// Rules with `os.version` never match. The object is not mutated;
/// fullscreen swaps the value in the result only.
pub fn evaluate_rule_object(
    obj: &serde_json::Map<String, Value>,
    mojang_os: &str,
    fullscreen: bool,
) -> Option<Vec<String>> {
    let empty = Vec::new();
    let rules = obj.get("rules").and_then(Value::as_array).unwrap_or(&empty);
    let mut value = obj.get("value").cloned().unwrap_or(Value::Null);
    let mut checksum = 0;
    for rule in rules {
        let action = rule.get("action").and_then(Value::as_str);
        if let Some(os) = rule.get("os").filter(|v| !v.is_null()) {
            let name_matches = os.get("name").and_then(Value::as_str) == Some(mojang_os);
            let version_free = os.get("version").is_none_or(Value::is_null);
            if name_matches && version_free {
                checksum += usize::from(action == Some("allow"));
            } else {
                checksum += usize::from(action == Some("disallow"));
            }
        } else if let Some(features) = rule.get("features").filter(|v| !v.is_null())
            && features.get("has_custom_resolution") == Some(&Value::Bool(true))
        {
            if fullscreen {
                value = serde_json::json!(["--fullscreen", "true"]);
            }
            checksum += 1;
        }
    }
    if checksum != rules.len() {
        return None;
    }
    Some(match value {
        Value::String(s) => vec![s],
        Value::Array(a) => a
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    })
}

/// Builds the full argument list (without the mod list file arguments of
/// 1.13+, which [`super::build_launch_plan`] appends).
pub(super) fn build_args(
    ctx: &LaunchContext,
    mods: &ModSelection,
    lite_loader: Option<&Path>,
) -> BuiltArgs {
    let fabric = ctx
        .server
        .modules
        .iter()
        .any(|m| m.module_type == ModuleType::Fabric);
    let natives_dir = ctx.native_dir.clone();
    let mut b = Builder {
        ctx,
        mods,
        lite_loader,
        fabric,
        natives: Vec::new(),
        natives_dir,
    };
    let args = if mc_version_at_least("1.13", &ctx.server.minecraft_version) {
        b.modern()
    } else {
        b.legacy()
    };
    BuiltArgs {
        args,
        natives: b.natives,
        natives_dir: b.natives_dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn redacts_secrets_without_mutating_the_input() {
        let input = strings(&[
            "--username",
            "u",
            "--accessToken",
            "token",
            "--clientId",
            "cid",
            "--xuid",
            "x",
            "--version",
            "v",
        ]);
        let out = redact_launch_arguments(&input);
        assert_eq!(
            out,
            strings(&[
                "--username",
                "u",
                "--accessToken",
                "***",
                "--clientId",
                "***",
                "--xuid",
                "***",
                "--version",
                "v"
            ])
        );
        assert_eq!(input[3], "token");
        assert_eq!(
            redact_launch_arguments(&strings(&["--accessToken"])),
            strings(&["--accessToken"])
        );
    }

    #[test]
    fn placeholder_is_greedy_and_takes_the_first_match() {
        assert_eq!(
            placeholder("${auth_player_name}").as_deref(),
            Some("auth_player_name")
        );
        assert_eq!(
            placeholder("-Djava.library.path=${natives_directory}").as_deref(),
            Some("natives_directory")
        );
        assert_eq!(placeholder("${a}x${b}").as_deref(), Some("a}x${b"));
        assert_eq!(placeholder("plain"), None);
    }

    fn obj(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn evaluates_rule_objects() {
        let mac = obj(
            serde_json::json!({"rules": [{"action": "allow", "os": {"name": "osx"}}], "value": ["-XstartOnFirstThread"]}),
        );
        assert_eq!(
            evaluate_rule_object(&mac, "osx", false),
            Some(strings(&["-XstartOnFirstThread"]))
        );
        assert_eq!(evaluate_rule_object(&mac, "linux", false), None);

        let win10 = obj(
            serde_json::json!({"rules": [{"action": "allow", "os": {"name": "windows", "version": "^10\\."}}],
            "value": ["-Dos.name=Windows 10", "-Dos.version=10.0"]}),
        );
        assert_eq!(evaluate_rule_object(&win10, "windows", false), None);

        let x86 = obj(
            serde_json::json!({"rules": [{"action": "allow", "os": {"arch": "x86"}}], "value": "-Xss1M"}),
        );
        assert_eq!(evaluate_rule_object(&x86, "windows", false), None);

        let res = obj(
            serde_json::json!({"rules": [{"action": "allow", "features": {"has_custom_resolution": true}}],
            "value": ["--width", "${resolution_width}", "--height", "${resolution_height}"]}),
        );
        assert_eq!(evaluate_rule_object(&res, "linux", false).unwrap().len(), 4);
        assert_eq!(
            evaluate_rule_object(&res, "linux", true),
            Some(strings(&["--fullscreen", "true"]))
        );

        let demo = obj(
            serde_json::json!({"rules": [{"action": "allow", "features": {"is_demo_user": true}}], "value": "--demo"}),
        );
        assert_eq!(evaluate_rule_object(&demo, "linux", false), None);

        let not_osx = obj(
            serde_json::json!({"rules": [{"action": "disallow", "os": {"name": "osx"}}], "value": "x"}),
        );
        assert_eq!(
            evaluate_rule_object(&not_osx, "linux", false),
            Some(strings(&["x"]))
        );
    }
}
