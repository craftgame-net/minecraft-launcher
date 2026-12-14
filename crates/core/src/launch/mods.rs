//! Mod selection, server libraries and mod lists.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use crate::config::{ModMap, ModSetting, is_mod_enabled};
use crate::distribution::{Module, ModuleType};

/// `group:artifact[:classifier]`; empty for modules without a Maven id.
pub(super) fn versionless(m: &Module) -> String {
    m.versionless_identifier().unwrap_or_default()
}

fn extensionless(m: &Module) -> String {
    m.extensionless_identifier().unwrap_or_default()
}

/// Mods chosen for launch: Forge/Fabric mods and LiteLoader mods.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModSelection {
    pub f_mods: Vec<Module>,
    pub l_mods: Vec<Module>,
}

/// `resolveModConfiguration`: required mods plus enabled optional ones;
/// sub-mods come before their parent.
///
/// A mod without a nested config entry recurses with an empty map.
pub fn resolve_mod_configuration(cfg: &ModMap, modules: &[Module]) -> ModSelection {
    let mut out = ModSelection::default();
    let empty = ModMap::new();
    for m in modules.iter().filter(|m| m.module_type.is_mod_type()) {
        let setting = cfg.get(&versionless(m));
        let included = !m.required.is_optional() || is_mod_enabled(setting, Some(m.required.def));
        if !included {
            continue;
        }
        if m.has_sub_modules() {
            let nested = match setting {
                Some(ModSetting::Nested { mods, .. }) => mods,
                _ => &empty,
            };
            let sub = resolve_mod_configuration(nested, &m.sub_modules);
            out.f_mods.extend(sub.f_mods);
            out.l_mods.extend(sub.l_mods);
            if m.module_type == ModuleType::LiteLoader {
                continue;
            }
        }
        if matches!(m.module_type, ModuleType::ForgeMod | ModuleType::FabricMod) {
            out.f_mods.push(m.clone());
        } else {
            out.l_mods.push(m.clone());
        }
    }
    out
}

/// `setupLiteLoader`: path of the usable top-level LiteLoader, if any (the
/// last one wins). Optional ones must be enabled; the file must exist.
pub fn lite_loader_path(cfg: &ModMap, modules: &[Module]) -> Option<PathBuf> {
    let mut found = None;
    for m in modules
        .iter()
        .filter(|m| m.module_type == ModuleType::LiteLoader)
    {
        let enabled = !m.required.is_optional()
            || is_mod_enabled(cfg.get(&versionless(m)), Some(m.required.def));
        if enabled && m.path.exists() {
            found = Some(m.path.clone());
        }
    }
    found
}

/// Libraries of sub-modules (recursive): `Library` entries with
/// `classpath != false`, keyed by versionless id.
pub fn resolve_module_libraries(module: &Module, out: &mut IndexMap<String, PathBuf>) {
    for sm in &module.sub_modules {
        if sm.module_type == ModuleType::Library && sm.classpath() {
            out.insert(versionless(sm), sm.path.clone());
        }
        resolve_module_libraries(sm, out);
    }
}

/// Libraries contributed by the server: top-level `ForgeHosted`, `Fabric`
/// and `Library` modules with their sub-libraries, then sub-libraries of
/// the selected mods. A top-level `classpath: false` is ignored.
pub fn resolve_server_libraries(modules: &[Module], mods: &[Module]) -> IndexMap<String, PathBuf> {
    let mut out = IndexMap::new();
    for m in modules {
        if matches!(
            m.module_type,
            ModuleType::ForgeHosted | ModuleType::Fabric | ModuleType::Library
        ) {
            out.insert(versionless(m), m.path.clone());
            resolve_module_libraries(m, &mut out);
        }
    }
    for m in mods {
        resolve_module_libraries(m, &mut out);
    }
    out
}

/// `_lteMinorVersion`: Forge's Minecraft minor version (`1.7.10-…` → 7) is
/// at most `version`.
pub fn lte_minor_version(mod_loader_id: &str, version: u32) -> bool {
    let minor = mod_loader_id
        .split('-')
        .next()
        .and_then(|v| v.split('.').nth(1));
    minor
        .and_then(|m| m.trim().parse::<u32>().ok())
        .is_some_and(|m| m <= version)
}

/// `_requiresAbsolute`: Forge 14.23.3.2655 and newer read `absolute:` mod
/// repository roots.
pub fn requires_absolute(mod_loader_id: &str) -> bool {
    if lte_minor_version(mod_loader_id, 9) {
        return false;
    }
    let Some(version) = mod_loader_id.split('-').nth(2) else {
        return true;
    };
    const MIN: [i64; 4] = [14, 23, 3, 2655];
    for (part, min) in version.split('.').zip(MIN) {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        let Ok(parsed) = digits.parse::<i64>() else {
            continue;
        };
        if parsed < min {
            return false;
        }
        if parsed > min {
            return true;
        }
    }
    true
}

/// `constructJSONModList` for Forge (`forgeModList.json`) or LiteLoader
/// (`liteloaderModList.json`), with 4-space indentation.
pub fn json_mod_list(forge: bool, mods: &[Module], common_dir: &Path, absolute: bool) -> String {
    let prefix = if forge && absolute { "absolute:" } else { "" };
    let ids: Vec<String> = mods
        .iter()
        .map(|m| {
            if forge {
                extensionless(m)
            } else {
                m.maven_identifier().unwrap_or_default()
            }
        })
        .collect();
    let value = serde_json::json!({
        "repositoryRoot": format!("{prefix}{}", common_dir.join("modstore").display()),
        "modRef": ids,
    });
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    serde::Serialize::serialize(&value, &mut ser).expect("serialising JSON to memory");
    String::from_utf8(buf).expect("JSON is UTF-8")
}

/// `constructModList` (1.13+): file text and the arguments that point to it.
/// `None` when there are no mods (no file, no arguments).
pub fn mod_list_args(
    fabric: bool,
    mods: &[Module],
    list_file: &Path,
) -> Option<(String, Vec<String>)> {
    let lines: Vec<String> = mods
        .iter()
        .map(|m| {
            if fabric {
                m.path.display().to_string()
            } else {
                extensionless(m)
            }
        })
        .collect();
    let text = lines.join("\n");
    if text.is_empty() {
        return None;
    }
    let file = list_file.display().to_string();
    let args = if fabric {
        vec!["--fabric.addMods".into(), format!("@{file}")]
    } else {
        let roots = Path::new("..").join("..").join("common").join("modstore");
        vec![
            "--fml.mavenRoots".into(),
            roots.display().to_string(),
            "--fml.modLists".into(),
            file,
        ]
    };
    Some((text, args))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::distribution::maven::get_maven_components;
    use crate::distribution::{Artifact, Required};

    /// A required module; `id` is a Maven id.
    pub fn module(kind: ModuleType, id: &str, path: impl Into<PathBuf>) -> Module {
        Module {
            id: id.into(),
            name: id.into(),
            module_type: kind,
            classpath: None,
            required: Required::default(),
            artifact: Artifact::default(),
            maven: get_maven_components(id, "jar").ok(),
            path: path.into(),
            sub_modules: Vec::new(),
            modrinth: None,
        }
    }

    fn m(kind: ModuleType, id: &str) -> Module {
        module(kind, id, format!("/{id}"))
    }

    fn optional(mut m: Module, def: bool) -> Module {
        m.required = Required { value: false, def };
        m
    }

    #[test]
    fn requires_absolute_distinguishes_old_and_new_forge() {
        assert!(lte_minor_version("1.7.10-forge-10.13.4.1614", 9));
        assert!(!requires_absolute("1.7.10-forge-10.13.4.1614"));
        assert!(!lte_minor_version("1.12.2-forge-14.23.5.2847", 9));
        assert!(requires_absolute("1.12.2-forge-14.23.5.2847"));
        assert!(!requires_absolute("1.12.2-forge-14.23.2.2654"));
        assert!(requires_absolute("1.12.2-forge-14.23.3.2655"));
        assert!(requires_absolute("1.12.2-forge"));
    }

    #[test]
    fn resolve_module_libraries_walks_submodules_and_skips_non_classpath_libs() {
        let mut root = module(ModuleType::File, "root", "/root");
        let mut skip = module(ModuleType::Library, "g:skip", "/skip");
        skip.classpath = Some(false);
        root.sub_modules = vec![module(ModuleType::Library, "g:leaf", "/leaf"), skip];
        let mut out = IndexMap::new();
        resolve_module_libraries(&root, &mut out);
        assert_eq!(
            out,
            IndexMap::from([("g:leaf".to_string(), PathBuf::from("/leaf"))])
        );
    }

    #[test]
    fn mod_selection_respects_config_and_puts_children_first() {
        let mut parent = m(ModuleType::ForgeMod, "g:parent:1");
        parent.sub_modules = vec![
            optional(m(ModuleType::ForgeMod, "g:child:1"), true),
            m(ModuleType::Library, "g:lib:1"),
        ];
        // Required parent without a config entry: no crash.
        let mut lite = m(ModuleType::LiteLoader, "g:ll:1");
        lite.sub_modules = vec![m(ModuleType::LiteMod, "g:litemod:1")];
        let modules = vec![
            m(ModuleType::Library, "g:notamod:1"),
            optional(m(ModuleType::ForgeMod, "g:opt:1"), true),
            optional(m(ModuleType::ForgeMod, "g:off:1"), false),
            parent,
            lite,
            m(ModuleType::FabricMod, "g:fabric:1"),
        ];
        let ids = |v: &[Module]| v.iter().map(versionless).collect::<Vec<_>>();

        let sel = resolve_mod_configuration(&ModMap::new(), &modules);
        assert_eq!(
            ids(&sel.f_mods),
            ["g:opt", "g:child", "g:parent", "g:fabric"]
        );
        assert_eq!(ids(&sel.l_mods), ["g:litemod"]);

        let mut cfg = ModMap::new();
        cfg.insert("g:opt".into(), ModSetting::Enabled(false));
        cfg.insert(
            "g:off".into(),
            ModSetting::Nested {
                value: None,
                mods: ModMap::new(),
            },
        );
        let mut nested = ModMap::new();
        nested.insert("g:child".into(), ModSetting::Enabled(false));
        cfg.insert(
            "g:parent".into(),
            ModSetting::Nested {
                value: Some(true),
                mods: nested,
            },
        );
        let sel = resolve_mod_configuration(&cfg, &modules);
        assert_eq!(ids(&sel.f_mods), ["g:off", "g:parent", "g:fabric"]);
    }

    #[test]
    fn writes_json_mod_lists_with_four_spaces() {
        let a = m(ModuleType::ForgeMod, "g:a:1");
        // The root is JSON-escaped, so build the expectation the same way.
        let root = Path::new("/c").join("modstore");
        let json_str = |s: String| serde_json::to_string(&s).unwrap();
        let text = json_mod_list(true, std::slice::from_ref(&a), Path::new("/c"), true);
        assert_eq!(
            text,
            format!(
                "{{\n    \"repositoryRoot\": {},\n    \"modRef\": [\n        \"g:a:1\"\n    ]\n}}",
                json_str(format!("absolute:{}", root.display()))
            )
        );
        let text = json_mod_list(false, &[a], Path::new("/c"), true);
        assert!(text.contains(&format!(
            "\"repositoryRoot\": {}",
            json_str(root.display().to_string())
        )));
        assert!(text.contains("\"g:a:1@jar\""));
    }

    #[test]
    fn json_mod_list_escapes_windows_style_roots() {
        // Windows shape: `absolute:` + backslash path, escaped by JSON.
        let a = m(ModuleType::ForgeMod, "g:a:1");
        let text = json_mod_list(true, &[a], Path::new("C:\\cgn\\common"), true);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let root = value["repositoryRoot"].as_str().unwrap();
        assert!(root.starts_with("absolute:C:\\cgn\\common"));
        assert!(root.ends_with("modstore"));
        assert!(text.contains("absolute:C:\\\\cgn\\\\common"));
    }

    #[test]
    fn mod_list_args_for_forge_and_fabric() {
        let (a, b) = (
            m(ModuleType::ForgeMod, "g:a:1"),
            m(ModuleType::ForgeMod, "g:b:2"),
        );
        let file = Path::new("/i/forgeMods.list");
        let (text, args) = mod_list_args(false, &[a.clone(), b.clone()], file).unwrap();
        assert_eq!(text, "g:a:1\ng:b:2");
        let roots = Path::new("..").join("..").join("common").join("modstore");
        assert_eq!(
            args,
            [
                "--fml.mavenRoots",
                roots.to_str().unwrap(),
                "--fml.modLists",
                "/i/forgeMods.list"
            ]
        );
        let (text, args) = mod_list_args(true, &[a, b], file).unwrap();
        assert_eq!(text, "/g:a:1\n/g:b:2");
        assert_eq!(args, ["--fabric.addMods", "@/i/forgeMods.list"]);
        assert!(mod_list_args(true, &[], file).is_none());
    }
}
