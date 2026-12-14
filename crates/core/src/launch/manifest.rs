//! The parts of a Mojang / mod loader version JSON that the launch uses.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

/// A version JSON (`<common>/versions/<id>/<id>.json`). Unknown fields are ignored.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionJson {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    /// Asset index name, e.g. `5` or `1.12`.
    #[serde(default)]
    pub assets: String,
    #[serde(default)]
    pub main_class: String,
    /// Space-separated game arguments of versions before 1.13.
    pub minecraft_arguments: Option<String>,
    pub arguments: Option<Arguments>,
    #[serde(default)]
    pub libraries: Vec<Library>,
}

impl VersionJson {
    pub fn from_value(value: Value) -> serde_json::Result<Self> {
        serde_json::from_value(value)
    }
}

/// `arguments` of 1.13+ version JSONs: strings or rule objects.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Value>,
    #[serde(default)]
    pub jvm: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub downloads: LibraryDownloads,
    /// OS name → classifier key, e.g. `natives-windows-${arch}`.
    pub natives: Option<HashMap<String, String>>,
    pub extract: Option<Extract>,
    pub rules: Option<Vec<Rule>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LibraryDownloads {
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub classifiers: HashMap<String, Artifact>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Artifact {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Extract {
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Rule {
    pub action: Option<String>,
    pub os: Option<OsRule>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OsRule {
    pub name: Option<String>,
}

/// `isLibraryCompatible`: without rules, natives must list the OS; with
/// rules, the first rule having both `action` and `os` decides.
pub fn is_library_compatible(
    rules: Option<&[Rule]>,
    natives: Option<&HashMap<String, String>>,
    mojang_os: &str,
) -> bool {
    let Some(rules) = rules else {
        return natives.is_none_or(|n| n.contains_key(mojang_os));
    };
    for rule in rules {
        let (Some(action), Some(os)) = (&rule.action, &rule.os) else {
            continue;
        };
        let matches = os.name.as_deref() == Some(mojang_os);
        match action.as_str() {
            "allow" => return matches,
            "disallow" => return !matches,
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(json: Value) -> Vec<Rule> {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn is_library_compatible_respects_rules_and_natives() {
        assert!(is_library_compatible(None, None, "linux"));
        let natives = HashMap::from([("linux".to_string(), "natives-linux".to_string())]);
        assert!(is_library_compatible(None, Some(&natives), "linux"));
        assert!(!is_library_compatible(None, Some(&natives), "osx"));
        let allow = rules(serde_json::json!([{"action": "allow", "os": {"name": "linux"}}]));
        assert!(is_library_compatible(Some(&allow), None, "linux"));
        let other = rules(serde_json::json!([{"action": "allow", "os": {"name": "other-os"}}]));
        assert!(!is_library_compatible(Some(&other), None, "linux"));
        let lwjgl = rules(
            serde_json::json!([{"action": "allow"}, {"action": "disallow", "os": {"name": "osx"}}]),
        );
        assert!(is_library_compatible(Some(&lwjgl), None, "linux"));
        assert!(!is_library_compatible(Some(&lwjgl), None, "osx"));
        assert!(is_library_compatible(Some(&[]), None, "linux"));
    }
}
