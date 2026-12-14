//! Java installs listed in the Windows registry.
//!
//! The registry is behind [`RegistryView`] so the logic is testable on
//! every OS; [`system_registry`] gives the real one on Windows.

use std::path::PathBuf;

use super::version::parse_java_runtime_version;

/// Keys under `HKLM` (64-bit view) that list Java installs.
pub const JAVA_REGISTRY_KEYS: [&str; 4] = [
    "SOFTWARE\\JavaSoft\\Java Runtime Environment",
    "SOFTWARE\\JavaSoft\\Java Development Kit",
    "SOFTWARE\\JavaSoft\\JRE",
    "SOFTWARE\\JavaSoft\\JDK",
];

/// Read access to `HKLM` in the 64-bit view.
pub trait RegistryView {
    /// Names of the subkeys of `key`; `Ok(None)` if the key does not exist.
    fn subkeys(&self, key: &str) -> std::io::Result<Option<Vec<String>>>;
    /// String value `JavaHome` of `key\sub`.
    fn java_home(&self, key: &str, sub: &str) -> std::io::Result<Option<String>>;
}

/// Java roots from the registry, in key order.
///
/// A version subkey counts if it is a number (`1.8` → 8, `17`) or a parsable
/// Java version; `(x86)` homes are skipped. A failing
/// `JavaHome` read is logged and skipped instead of crashing.
pub fn registry_java_roots(reg: &dyn RegistryView) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for key in JAVA_REGISTRY_KEYS {
        let subkeys = match reg.subkeys(key) {
            Ok(Some(keys)) => keys,
            Ok(None) => continue,
            Err(e) => {
                tracing::error!("Error while retrieving registry subkeys of {key}: {e}");
                continue;
            }
        };
        for sub in subkeys {
            let name = sub.rsplit('\\').next().unwrap_or("").trim();
            if name.is_empty() || version_key_major(name) <= -1.0 {
                continue;
            }
            match reg.java_home(key, &sub) {
                Ok(Some(home)) if !home.contains("(x86)") => out.push(PathBuf::from(home)),
                Ok(_) => {}
                Err(e) => tracing::warn!("Unable to read JavaHome of {key}\\{sub}: {e}"),
            }
        }
    }
    out
}

/// Major version of a registry subkey name, `-1` if unknown.
fn version_key_major(name: &str) -> f64 {
    match name.parse::<f64>() {
        Ok(f) if f.is_finite() => {
            if f < 2.0 {
                (f % 1.0) * 10.0
            } else {
                f
            }
        }
        _ => parse_java_runtime_version(name).map_or(-1.0, |v| f64::from(v.major)),
    }
}

/// The real registry on Windows, `None` elsewhere.
pub fn system_registry() -> Option<Box<dyn RegistryView>> {
    #[cfg(windows)]
    {
        Some(Box::new(windows::SystemRegistry))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod windows {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

    pub struct SystemRegistry;

    fn open(path: &str) -> std::io::Result<Option<RegKey>> {
        match RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
        {
            Ok(key) => Ok(Some(key)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    impl super::RegistryView for SystemRegistry {
        fn subkeys(&self, key: &str) -> std::io::Result<Option<Vec<String>>> {
            let Some(k) = open(key)? else { return Ok(None) };
            k.enum_keys().collect::<std::io::Result<Vec<_>>>().map(Some)
        }

        fn java_home(&self, key: &str, sub: &str) -> std::io::Result<Option<String>> {
            let Some(k) = open(&format!("{key}\\{sub}"))? else {
                return Ok(None);
            };
            match k.get_value::<String, _>("JavaHome") {
                Ok(v) => Ok(Some(v)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct FakeRegistry {
        keys: HashMap<&'static str, Vec<&'static str>>,
        homes: HashMap<String, std::io::Result<Option<String>>>,
    }

    impl FakeRegistry {
        fn add(&mut self, key: &'static str, sub: &'static str, home: &str) {
            self.keys.entry(key).or_default().push(sub);
            self.homes
                .insert(format!("{key}\\{sub}"), Ok(Some(home.into())));
        }
    }

    impl RegistryView for FakeRegistry {
        fn subkeys(&self, key: &str) -> std::io::Result<Option<Vec<String>>> {
            Ok(self
                .keys
                .get(key)
                .map(|v| v.iter().map(|s| s.to_string()).collect()))
        }
        fn java_home(&self, key: &str, sub: &str) -> std::io::Result<Option<String>> {
            match self.homes.get(&format!("{key}\\{sub}")) {
                Some(Ok(v)) => Ok(v.clone()),
                Some(Err(_)) => Err(std::io::Error::other("boom")),
                None => Ok(None),
            }
        }
    }

    fn sorted(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
        v.sort();
        v
    }

    #[test]
    fn discovers_64_bit_registry_java_installs_and_skips_x86() {
        let mut reg = FakeRegistry::default();
        reg.add(JAVA_REGISTRY_KEYS[2], "17", "C:\\Java\\jre-17");
        reg.add(JAVA_REGISTRY_KEYS[3], "21.0.1", "C:\\Java\\jdk-21");
        reg.add(JAVA_REGISTRY_KEYS[0], "1.8", "C:\\Java\\jre1.8");
        reg.keys
            .get_mut(JAVA_REGISTRY_KEYS[0])
            .unwrap()
            .push("1.8.0_292");
        reg.homes.insert(
            format!("{}\\1.8.0_292", JAVA_REGISTRY_KEYS[0]),
            Ok(Some("C:\\Program Files (x86)\\Java\\jre1.8".into())),
        );
        assert_eq!(
            sorted(registry_java_roots(&reg)),
            ["C:\\Java\\jdk-21", "C:\\Java\\jre-17", "C:\\Java\\jre1.8"].map(PathBuf::from)
        );
    }

    #[test]
    fn skips_unparseable_version_keys_and_failed_reads() {
        let mut reg = FakeRegistry::default();
        reg.add(JAVA_REGISTRY_KEYS[3], "beta", "C:\\Java\\beta");
        reg.add(JAVA_REGISTRY_KEYS[3], "17.0.2", "C:\\Java\\jdk-17");
        reg.keys.get_mut(JAVA_REGISTRY_KEYS[3]).unwrap().push("21");
        reg.homes.insert(
            format!("{}\\21", JAVA_REGISTRY_KEYS[3]),
            Err(std::io::Error::other("x")),
        );
        assert_eq!(
            registry_java_roots(&reg),
            [PathBuf::from("C:\\Java\\jdk-17")]
        );
    }

    #[test]
    fn no_registry_keys_yields_an_empty_list() {
        assert!(registry_java_roots(&FakeRegistry::default()).is_empty());
    }
}
