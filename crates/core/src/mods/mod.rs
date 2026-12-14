//! Mod configurations synced with the distribution, and shaderpacks.
//!
//! The stored format is [`crate::config::ModConfiguration`].

pub mod shaderpacks;

use crate::config::{Config, ModConfiguration, ModMap, ModSetting};
use crate::distribution::{Distribution, Module, Required};

/// `isModEnabled(cfg, required)`: the stored setting, else `required.def`,
/// else true.
pub fn is_mod_enabled(setting: Option<&ModSetting>, required: Option<Required>) -> bool {
    crate::config::is_mod_enabled(setting, required.map(|r| r.def))
}

/// Default setting for `origin` built from its submodules (`scanOptionalSubModules`).
///
/// Returns a nested setting when some mod-type submodule is optional (or
/// has optional mods below it), else `origin.required.def` as a bool.
fn scan(subs: &[Module], origin: &Module) -> ModSetting {
    let mut mods = ModMap::new();
    for sub in subs.iter().filter(|s| s.module_type.is_mod_type()) {
        let Some(key) = sub.versionless_identifier() else {
            continue;
        };
        if sub.required.is_optional() {
            mods.insert(key, scan(&sub.sub_modules, sub));
        } else if sub.has_sub_modules() {
            let v = scan(&sub.sub_modules, sub);
            if matches!(v, ModSetting::Nested { .. }) {
                mods.insert(key, v);
            }
        }
    }
    if mods.is_empty() {
        return ModSetting::Enabled(origin.required.def);
    }
    let value = origin.required.is_optional().then_some(origin.required.def);
    ModSetting::Nested { value, mods }
}

/// Keeps the user's old choices inside the new shape.
///
/// `n_required` is true for a required top-level mod; nested calls always
/// pass false.
pub fn merge(old: &ModSetting, new: ModSetting, n_required: bool) -> ModSetting {
    match (old, new) {
        (ModSetting::Enabled(o), ModSetting::Enabled(_)) => ModSetting::Enabled(*o),
        (ModSetting::Enabled(o), ModSetting::Nested { value, mods }) => ModSetting::Nested {
            value: if n_required { value } else { Some(*o) },
            mods,
        },
        (ModSetting::Nested { value, .. }, ModSetting::Enabled(_)) => {
            ModSetting::Enabled(value.unwrap_or(true))
        }
        (
            ModSetting::Nested {
                value: ov,
                mods: om,
            },
            ModSetting::Nested { value, mut mods },
        ) => {
            for (key, n) in mods.iter_mut() {
                if let Some(o) = om.get(key) {
                    *n = merge(o, n.clone(), false);
                }
            }
            ModSetting::Nested {
                value: if n_required {
                    value
                } else {
                    Some(ov.unwrap_or(true))
                },
                mods,
            }
        }
    }
}

/// Rebuilds the mod configurations for every server of the index.
/// Entries of servers no longer in the index are dropped.
pub fn sync_mod_configurations(
    distribution: &Distribution,
    old: &[ModConfiguration],
) -> Vec<ModConfiguration> {
    distribution
        .servers
        .iter()
        .map(|server| {
            let old_mods = old.iter().find(|c| c.id == server.id).map(|c| &c.mods);
            let mut mods = ModMap::new();
            for m in server
                .modules
                .iter()
                .filter(|m| m.module_type.is_mod_type())
            {
                let Some(key) = m.versionless_identifier() else {
                    continue;
                };
                let n_required = !m.required.is_optional();
                if n_required && !m.has_sub_modules() {
                    continue;
                }
                let n = scan(&m.sub_modules, m);
                if n_required && !matches!(n, ModSetting::Nested { .. }) {
                    continue;
                }
                let setting = match old_mods.and_then(|o| o.get(&key)) {
                    Some(o) => merge(o, n, n_required),
                    None => n,
                };
                mods.insert(key, setting);
            }
            ModConfiguration {
                id: server.id.clone(),
                mods,
            }
        })
        .collect()
}

/// Syncs the config's mod configurations with the index. The caller saves.
pub fn sync_config(config: &mut Config, distribution: &Distribution) {
    let synced = sync_mod_configurations(distribution, &config.mod_configurations());
    config.set_mod_configurations(&synced);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::Path;

    fn distro(modules: Value) -> Distribution {
        let raw = json!({"servers": [{"id": "s", "address": "h", "modules": modules}]});
        Distribution::from_value(raw, Path::new("/c"), Path::new("/i")).unwrap()
    }

    fn to_json(cfgs: &[ModConfiguration]) -> Value {
        serde_json::to_value(cfgs).unwrap()
    }

    fn cfgs(v: Value) -> Vec<ModConfiguration> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn is_mod_enabled_cases() {
        let s = |v: Value| serde_json::from_value::<ModSetting>(v).unwrap();
        assert!(is_mod_enabled(None, None));
        assert!(is_mod_enabled(Some(&s(json!(true))), None));
        assert!(!is_mod_enabled(Some(&s(json!(false))), None));
        assert!(!is_mod_enabled(Some(&s(json!({"value": false}))), None));
        assert!(is_mod_enabled(Some(&s(json!({"value": true}))), None));
        assert!(is_mod_enabled(Some(&s(json!({}))), None));
        assert!(!is_mod_enabled(
            None,
            Some(Required {
                value: false,
                def: false
            })
        ));
        assert!(is_mod_enabled(
            None,
            Some(Required {
                value: false,
                def: true
            })
        ));
    }

    #[test]
    fn sync_example_from_the_spec() {
        let opt = |def: bool| json!({"value": false, "def": def});
        let d = distro(json!([{
            "id": "a:b:1", "type": "FabricMod", "required": opt(false), "artifact": {"url": "u"},
            "subModules": [{"id": "a:c:1", "type": "FabricMod", "required": opt(true), "artifact": {"url": "u"}}]
        }]));
        let fresh = sync_mod_configurations(&d, &[]);
        assert_eq!(
            to_json(&fresh),
            json!([{"id": "s", "mods": {"a:b": {"value": false, "mods": {"a:c": true}}}}])
        );

        // The user enables a:b, then the index drops a:c.
        let user =
            cfgs(json!([{"id": "s", "mods": {"a:b": {"value": true, "mods": {"a:c": true}}}}]));
        let d2 = distro(
            json!([{"id": "a:b:1", "type": "FabricMod", "required": opt(false), "artifact": {"url": "u"}}]),
        );
        assert_eq!(
            to_json(&sync_mod_configurations(&d2, &user)),
            json!([{"id": "s", "mods": {"a:b": true}}])
        );
    }

    #[test]
    fn sync_keeps_choices_and_drops_old_servers() {
        let opt = json!({"value": false, "def": true});
        let d = distro(json!([
            {"id": "g:required:1", "type": "ForgeMod", "artifact": {"url": "u"}},
            {"id": "g:lib:1", "type": "Library", "required": {"value": false}, "artifact": {"url": "u"}},
            {"id": "g:opt:1", "type": "FabricMod", "required": opt, "artifact": {"url": "u"}},
            {"id": "g:parent:1", "type": "LiteMod", "artifact": {"url": "u"}, "subModules": [
                {"id": "g:child:1:cls", "type": "LiteMod", "required": opt, "artifact": {"url": "u"}},
                {"id": "g:req-child:1", "type": "LiteMod", "artifact": {"url": "u"}}
            ]},
            {"id": "g:parent2:1", "type": "FabricMod", "artifact": {"url": "u"}, "subModules": [
                {"id": "g:req-child:1", "type": "FabricMod", "artifact": {"url": "u"}}
            ]}
        ]));
        let old = cfgs(json!([
            {"id": "s", "mods": {"g:opt": false, "g:parent": {"mods": {"g:child:cls": false}}}},
            {"id": "gone", "mods": {}}
        ]));
        let synced = sync_mod_configurations(&d, &old);
        assert_eq!(
            to_json(&synced),
            json!([{"id": "s", "mods": {
                "g:opt": false,
                "g:parent": {"mods": {"g:child:cls": false}}
            }}])
        );
    }

    #[test]
    fn merge_table() {
        let s = |v: Value| serde_json::from_value::<ModSetting>(v).unwrap();
        let j = |m: ModSetting| serde_json::to_value(m).unwrap();
        assert_eq!(
            j(merge(&s(json!(false)), s(json!(true)), false)),
            json!(false)
        );
        assert_eq!(
            j(merge(
                &s(json!(false)),
                s(json!({"mods": {"x": true}})),
                false
            )),
            json!({"value": false, "mods": {"x": true}})
        );
        assert_eq!(
            j(merge(
                &s(json!(false)),
                s(json!({"mods": {"x": true}})),
                true
            )),
            json!({"mods": {"x": true}})
        );
        assert_eq!(
            j(merge(&s(json!({"mods": {}})), s(json!(false)), false)),
            json!(true)
        );
        assert_eq!(
            j(merge(
                &s(json!({"value": false, "mods": {}})),
                s(json!(true)),
                false
            )),
            json!(false)
        );
        assert_eq!(
            j(merge(
                &s(json!({"mods": {"x": false, "y": true}})),
                s(json!({"value": false, "mods": {"x": true, "z": true}})),
                false
            )),
            json!({"value": true, "mods": {"x": false, "z": true}})
        );
        // An old object without `mods` is accepted.
        assert_eq!(
            j(merge(
                &s(json!({"value": false})),
                s(json!({"mods": {"x": true}})),
                false
            )),
            json!({"value": false, "mods": {"x": true}})
        );
    }
}
