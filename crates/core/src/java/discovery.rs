//! Finding and probing Java installations.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::version::{JavaVersion, parse_java_runtime_version};
use super::{
    JAVA_ENVS, ensure_java_dir_is_root, java_exec_from_root, launcher_runtime_dir, registry,
};
use crate::distribution::platform::{current_arch, current_platform};

/// Upper bound for one `java -XshowSettings`, so a hung JVM cannot block the scan.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// A HotSpot property value; `java.library.path` and continued lines are lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropValue {
    Single(String),
    List(Vec<String>),
}

impl PropValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PropValue::Single(s) => Some(s),
            PropValue::List(_) => None,
        }
    }
}

/// Properties printed by `java -XshowSettings:properties -version`.
pub type HotspotSettings = HashMap<String, PropValue>;

/// Parses the stderr of `-XshowSettings:properties`.
///
/// Lines indented by 4 spaces are `key = value`, lines indented by 8 continue
/// the previous key as a list. A value keeps text after a second
/// `=` and lines without `=` are skipped.
pub fn parse_hotspot_properties(stderr: &str) -> HotspotSettings {
    let mut ret = HotspotSettings::new();
    let mut last: Option<String> = None;
    for line in stderr.split('\n') {
        if line.starts_with("        ") {
            let Some(key) = &last else { continue };
            let entry = ret
                .entry(key.clone())
                .or_insert_with(|| PropValue::List(Vec::new()));
            if let PropValue::Single(s) = entry {
                *entry = PropValue::List(vec![std::mem::take(s)]);
            }
            if let PropValue::List(list) = entry {
                list.push(line.trim().to_owned());
            }
        } else if line.starts_with("    ") {
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_owned();
            ret.insert(key.clone(), PropValue::Single(val.trim().to_owned()));
            last = Some(key);
        }
    }
    if let Some(PropValue::Single(s)) = ret.get_mut("java.library.path") {
        let s = std::mem::take(s);
        ret.insert("java.library.path".into(), PropValue::List(vec![s]));
    }
    ret
}

/// Runs the executable and parses its properties; `None` if it is missing
/// or fails. `javaw.exe` is swapped for `java.exe`, which prints output.
pub async fn get_hotspot_settings(exec: &Path) -> Option<HotspotSettings> {
    if !exec.exists() {
        tracing::warn!(
            "Candidate JVM path does not exist, skipping. {}",
            exec.display()
        );
        return None;
    }
    let exe = exec.to_string_lossy().replace("javaw.exe", "java.exe");
    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(["-XshowSettings:properties", "-version"])
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    let output = match tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => out,
        Ok(Ok(out)) => {
            tracing::error!(
                "Failed to resolve JVM settings for '{exe}': exit {}",
                out.status
            );
            return None;
        }
        Ok(Err(e)) => {
            tracing::error!("Failed to resolve JVM settings for '{exe}': {e}");
            return None;
        }
        Err(_) => {
            tracing::error!("Timed out resolving JVM settings for '{exe}'");
            return None;
        }
    };
    Some(parse_hotspot_properties(&String::from_utf8_lossy(
        &output.stderr,
    )))
}

/// Probes every root, keeping the ones that answered, in order.
pub async fn resolve_jvm_settings(
    roots: &[PathBuf],
    platform: &str,
) -> Vec<(PathBuf, HotspotSettings)> {
    let mut out = Vec::new();
    for root in roots {
        if let Some(settings) = get_hotspot_settings(&java_exec_from_root(root, platform)).await {
            out.push((root.clone(), settings));
        }
    }
    out
}

/// A usable JVM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JvmDetails {
    pub version: JavaVersion,
    pub vendor: String,
    /// Java root.
    pub path: PathBuf,
}

impl JvmDetails {
    pub fn semver_str(&self) -> String {
        self.version.to_string()
    }
}

/// Keeps 64-bit JVMs (aarch64 ones on an arm64 launcher) whose version is
/// in `range`.
pub fn filter_applicable_java_paths(
    settings: &[(PathBuf, HotspotSettings)],
    range: &str,
    launcher_arch: &str,
) -> Vec<JvmDetails> {
    let get =
        |s: &HotspotSettings, k: &str| s.get(k).and_then(PropValue::as_str).map(str::to_owned);
    settings
        .iter()
        .filter(|(_, s)| get(s, "sun.arch.data.model").and_then(|v| js_parse_int(&v)) == Some(64))
        .filter(|(_, s)| {
            launcher_arch != "arm64" || get(s, "os.arch").as_deref() == Some("aarch64")
        })
        .filter_map(|(path, s)| {
            let raw = get(s, "java.version").unwrap_or_default();
            let Some(version) = parse_java_runtime_version(&raw) else {
                tracing::warn!("Failed to parse JVM version at {}: {raw}", path.display());
                return None;
            };
            let vendor = get(s, "java.vendor").unwrap_or_default();
            Some(JvmDetails {
                version,
                vendor,
                path: path.clone(),
            })
        })
        .filter(|d| d.version.satisfies(range))
        .collect()
}

fn js_parse_int(s: &str) -> Option<i64> {
    let digits: String = s
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Newest first; on equal versions paths without `jdk` come first.
///
/// The comparator is not symmetric for two non-JDK paths; with a stable
/// sort the input order wins.
pub fn rank_applicable_jvms(list: &mut [JvmDetails]) {
    list.sort_by(|a, b| {
        b.version.cmp(&a.version).then_with(|| {
            let jdk = |d: &JvmDetails| d.path.to_string_lossy().to_lowercase().contains("jdk");
            jdk(a).cmp(&jdk(b))
        })
    });
}

/// Every candidate root for the current platform, deduplicated.
pub fn validatable_java_paths(data_dir: &Path) -> Vec<PathBuf> {
    let platform = current_platform();
    let runtime = launcher_runtime_dir(data_dir, current_arch());
    let mut out = Vec::new();
    match platform {
        "win32" => {
            out.extend(env_roots(platform));
            let dirs = windows_directory_candidates(&windows_drives(), &runtime);
            out.extend(directory_roots(&dirs, platform));
            if let Some(reg) = registry::system_registry() {
                out.extend(registry::registry_java_roots(reg.as_ref()));
            }
        }
        "darwin" => {
            out.extend(env_roots(platform));
            let dirs = [PathBuf::from("/Library/Java/JavaVirtualMachines"), runtime];
            out.extend(directory_roots(&dirs, platform));
            out.extend(path_roots(
                &[PathBuf::from(
                    "/Library/Internet Plug-Ins/JavaAppletPlugin.plugin",
                )],
                platform,
            ));
        }
        "linux" => {
            out.extend(env_roots(platform));
            out.extend(directory_roots(
                &[PathBuf::from("/usr/lib/jvm"), runtime],
                platform,
            ));
        }
        other => {
            tracing::warn!("Unable to discover Java installations on unknown platform {other}")
        }
    }
    dedup(out)
}

fn dedup(list: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    list.into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// Roots from `JAVA_HOME`, `JRE_HOME`, `JDK_HOME` whose directory exists.
fn env_roots(platform: &str) -> Vec<PathBuf> {
    JAVA_ENVS
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| ensure_java_dir_is_root(&v, platform))
        .filter(|root| root.exists())
        .collect()
}

/// Entries of each directory that contain a Java executable.
fn directory_roots(dirs: &[PathBuf], platform: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        found.sort();
        out.extend(
            found
                .into_iter()
                .filter(|p| java_exec_from_root(p, platform).exists()),
        );
    }
    out
}

fn path_roots(roots: &[PathBuf], platform: &str) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|r| java_exec_from_root(r, platform).exists())
        .cloned()
        .collect()
}

/// Folders searched on Windows: each vendor folder on every drive
/// (folder-major order), then the launcher runtime directory.
pub fn windows_directory_candidates(drives: &[String], runtime_dir: &Path) -> Vec<PathBuf> {
    const FOLDERS: [&str; 5] = [
        "Java",
        "Eclipse Adoptium",
        "Eclipse Foundation",
        "AdoptOpenJDK",
        "Amazon Corretto",
    ];
    let mut out = Vec::new();
    for folder in FOLDERS {
        for drive in drives {
            out.push(PathBuf::from(format!("{drive}Program Files\\{folder}")));
        }
    }
    out.push(runtime_dir.to_path_buf());
    out
}

/// Drive roots such as `C:\`.
///
/// Uses `GetLogicalDrives` rather than parsing PowerShell JSON, whose
/// single-drive output is not a list.
#[cfg(windows)]
pub fn windows_drives() -> Vec<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_RAMDISK
    const USABLE: [u32; 4] = [2, 3, 4, 6];
    let mask = unsafe { GetLogicalDrives() };
    let drives: Vec<String> = (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            USABLE.contains(&unsafe { GetDriveTypeW(wide.as_ptr()) })
        })
        .collect();
    if drives.is_empty() {
        vec!["C:\\".into()]
    } else {
        drives
    }
}

#[cfg(not(windows))]
pub fn windows_drives() -> Vec<String> {
    vec!["C:\\".into()]
}

/// Best JVM for `range` among all candidates, or `None`.
pub async fn discover_best_jvm_installation(data_dir: &Path, range: &str) -> Option<JvmDetails> {
    let roots = validatable_java_paths(data_dir);
    best_of(&roots, range).await
}

/// Validates one root against `range`; `None` if it is missing or unsuitable.
pub async fn validate_selected_jvm(root: &Path, range: &str) -> Option<JvmDetails> {
    if !root.exists() {
        return None;
    }
    best_of(&[root.to_path_buf()], range).await
}

async fn best_of(roots: &[PathBuf], range: &str) -> Option<JvmDetails> {
    let settings = resolve_jvm_settings(roots, current_platform()).await;
    let mut list = filter_applicable_java_paths(&settings, range, current_arch());
    rank_applicable_jvms(&mut list);
    list.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STDERR: &str = "Property settings:\n    java.library.path = /usr/lib/jvm/java-17/lib\n        /usr/java/packages/lib\n    java.version = 17.0.2\n    java.vendor = Eclipse Adoptium\n    url = a=b\nopenjdk version \"17.0.2\"\n";

    fn single(s: &str) -> PropValue {
        PropValue::Single(s.into())
    }

    #[test]
    fn parses_multi_line_properties() {
        let p = parse_hotspot_properties(STDERR);
        assert_eq!(
            p["java.library.path"],
            PropValue::List(vec![
                "/usr/lib/jvm/java-17/lib".into(),
                "/usr/java/packages/lib".into()
            ])
        );
        assert_eq!(p["java.version"], single("17.0.2"));
        assert_eq!(p["java.vendor"], single("Eclipse Adoptium"));
        assert_eq!(p["url"], single("a=b"));
        let p = parse_hotspot_properties("    java.library.path = /one\r\n");
        assert_eq!(p["java.library.path"], PropValue::List(vec!["/one".into()]));
    }

    #[tokio::test]
    async fn returns_none_when_the_executable_is_missing() {
        assert!(
            get_hotspot_settings(Path::new("/nonexistent/bin/javaw.exe"))
                .await
                .is_none()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probes_a_fake_java() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("java");
        let script = format!("#!/bin/sh\ncat >&2 <<'EOF'\n{STDERR}EOF\n");
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let p = get_hotspot_settings(&exe).await.unwrap();
        assert_eq!(p["java.version"], single("17.0.2"));
    }

    fn settings(model: &str, arch: &str, version: &str) -> HotspotSettings {
        HashMap::from([
            ("sun.arch.data.model".to_string(), single(model)),
            ("os.arch".to_string(), single(arch)),
            ("java.version".to_string(), single(version)),
            ("java.vendor".to_string(), single("V")),
        ])
    }

    #[test]
    fn filter_keeps_64_bit_implementations_in_range() {
        let input = vec![
            (PathBuf::from("/jdk17"), settings("64", "amd64", "17.0.2")),
            (PathBuf::from("/jre8"), settings("64", "amd64", "1.8.0_292")),
            (PathBuf::from("/jre8-32"), settings("32", "x86", "8.0.1")),
            (PathBuf::from("/bad"), settings("64", "amd64", "garbage")),
        ];
        let out = filter_applicable_java_paths(&input, ">=17.x", "x64");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, PathBuf::from("/jdk17"));
        assert_eq!(out[0].semver_str(), "17.0.2");
        assert_eq!(filter_applicable_java_paths(&input, "8.x", "x64").len(), 1);
        // arm64 launchers ignore x64 JVMs running under Rosetta.
        assert!(filter_applicable_java_paths(&input, ">=17.x", "arm64").is_empty());
        // GA builds report a bare major version.
        let ga = vec![(PathBuf::from("/jdk21"), settings("64", "aarch64", "21"))];
        assert_eq!(
            filter_applicable_java_paths(&ga, ">=21.x", "arm64").len(),
            1
        );
    }

    fn jvm(v: (u32, u32, u32), path: &str) -> JvmDetails {
        JvmDetails {
            version: JavaVersion::new(v.0, v.1, v.2),
            vendor: String::new(),
            path: path.into(),
        }
    }

    #[test]
    fn rank_orders_newest_first_and_prefers_jre_on_ties() {
        let mut list = vec![
            jvm((8, 0, 0), "/jre8"),
            jvm((17, 0, 2), "/jdk17"),
            jvm((17, 0, 1), "/jdk17old"),
        ];
        rank_applicable_jvms(&mut list);
        let paths: Vec<_> = list.iter().map(|d| d.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/jdk17", "/jdk17old", "/jre8"]);

        let mut tie = vec![
            jvm((17, 0, 2), "/opt/JDK-17"),
            jvm((17, 0, 2), "/opt/b"),
            jvm((17, 0, 2), "/opt/a"),
        ];
        rank_applicable_jvms(&mut tie);
        let paths: Vec<_> = tie.iter().map(|d| d.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/opt/b", "/opt/a", "/opt/JDK-17"]);
    }

    #[test]
    fn windows_candidates_are_folder_major() {
        let dirs = windows_directory_candidates(&["C:\\".into(), "D:\\".into()], Path::new("R"));
        let dirs: Vec<_> = dirs.iter().map(|p| p.to_str().unwrap()).collect();
        assert_eq!(
            &dirs[..3],
            [
                "C:\\Program Files\\Java",
                "D:\\Program Files\\Java",
                "C:\\Program Files\\Eclipse Adoptium"
            ]
        );
        assert_eq!(dirs.len(), 11);
        assert_eq!(dirs[10], "R");
    }

    #[test]
    fn directory_discoverer_finds_roots_with_an_executable() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("jdk-17/bin")).unwrap();
        std::fs::write(tmp.path().join("jdk-17/bin/java"), "").unwrap();
        std::fs::create_dir_all(tmp.path().join("empty")).unwrap();
        let found = directory_roots(
            &[tmp.path().to_path_buf(), tmp.path().join("missing")],
            "linux",
        );
        assert_eq!(found, [tmp.path().join("jdk-17")]);
        assert_eq!(
            dedup(vec!["/a".into(), "/b".into(), "/a".into()]),
            [PathBuf::from("/a"), PathBuf::from("/b")]
        );
    }
}
