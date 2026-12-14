//! Java management: discovery, version checks and
//! JDK downloads.
//!
//! Platform and arch values are index names (`win32`/`darwin`/`linux`,
//! `x64`/`arm64`), see [`crate::distribution::platform`].

pub mod discovery;
pub mod download;
pub mod registry;
pub mod version;

use std::path::{Path, PathBuf};

pub use crate::distribution::{EffectiveJavaOptions, JdkDistribution, effective_java_options};
pub use discovery::{
    JvmDetails, discover_best_jvm_installation, filter_applicable_java_paths, rank_applicable_jvms,
    validate_selected_jvm,
};
pub use download::{RemoteJdk, download_jdk, extract_jdk, latest_open_jdk};
pub use version::{JavaVersion, parse_java_runtime_version};

/// Environment variables checked for a Java root, in order.
pub const JAVA_ENVS: [&str; 3] = ["JAVA_HOME", "JRE_HOME", "JDK_HOME"];

/// Executable inside a Java root.
///
/// On macOS a root without `Contents/Home` but with
/// `bin/java` (Homebrew, SDKMAN) resolves to `bin/java`; otherwise `Contents/Home/bin/java` is used.
pub fn java_exec_from_root(root: &Path, platform: &str) -> PathBuf {
    match platform {
        "win32" => root.join("bin").join("javaw.exe"),
        "darwin" => {
            let bundle = root.join("Contents").join("Home").join("bin").join("java");
            let plain = root.join("bin").join("java");
            if !bundle.exists() && plain.exists() {
                plain
            } else {
                bundle
            }
        }
        "linux" => root.join("bin").join("java"),
        _ => root.to_path_buf(),
    }
}

/// Turns a stored executable path back into its Java root.
///
/// macOS cuts at the first `/Contents/Home`, otherwise (and on every other
/// platform) at the first `/bin/java` (`\bin\java` on Windows).
pub fn ensure_java_dir_is_root(dir: &str, platform: &str) -> PathBuf {
    if platform == "darwin"
        && let Some(i) = dir.find("/Contents/Home")
    {
        return PathBuf::from(&dir[..i]);
    }
    let needle = if platform == "win32" {
        "\\bin\\java"
    } else {
        "/bin/java"
    };
    match dir.find(needle) {
        Some(i) => PathBuf::from(&dir[..i]),
        None => PathBuf::from(dir),
    }
}

/// Directory of launcher-managed runtimes: `<dataDir>/runtime/<arch>`.
pub fn launcher_runtime_dir(data_dir: &Path, arch: &str) -> PathBuf {
    data_dir.join("runtime").join(arch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_exec_from_root_resolves_the_platform_executable() {
        let root = Path::new("/opt/java");
        assert_eq!(
            java_exec_from_root(root, "win32"),
            root.join("bin").join("javaw.exe")
        );
        assert_eq!(
            java_exec_from_root(root, "darwin"),
            root.join("Contents/Home/bin/java")
        );
        assert_eq!(java_exec_from_root(root, "linux"), root.join("bin/java"));
        assert_eq!(java_exec_from_root(root, "freebsd"), root);
    }

    #[test]
    fn mac_root_without_bundle_uses_bin_java() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("bin")).unwrap();
        std::fs::write(tmp.path().join("bin/java"), "").unwrap();
        assert_eq!(
            java_exec_from_root(tmp.path(), "darwin"),
            tmp.path().join("bin/java")
        );
        // The darwin string logic assumes `/` separators, so only Unix hosts run it.
        #[cfg(unix)]
        {
            let exe = tmp.path().join("bin").join("java");
            let root = ensure_java_dir_is_root(exe.to_str().unwrap(), "darwin");
            assert_eq!(root, tmp.path());
        }
    }

    #[test]
    fn ensure_java_dir_is_root_strips_the_executable_path() {
        assert_eq!(
            ensure_java_dir_is_root("/Library/Java/x/Contents/Home", "darwin"),
            PathBuf::from("/Library/Java/x")
        );
        assert_eq!(
            ensure_java_dir_is_root("/Library/Java/x/Contents/Home/bin/java", "darwin"),
            PathBuf::from("/Library/Java/x")
        );
        assert_eq!(
            ensure_java_dir_is_root("/usr/lib/jvm/jdk/bin/java", "linux"),
            PathBuf::from("/usr/lib/jvm/jdk")
        );
        assert_eq!(
            ensure_java_dir_is_root("C:\\jdk\\bin\\javaw.exe", "win32"),
            PathBuf::from("C:\\jdk")
        );
        assert_eq!(
            ensure_java_dir_is_root("/usr/lib/jvm/jdk", "linux"),
            PathBuf::from("/usr/lib/jvm/jdk")
        );
    }

    #[test]
    fn env_list_and_runtime_dir() {
        assert_eq!(JAVA_ENVS, ["JAVA_HOME", "JRE_HOME", "JDK_HOME"]);
        assert_eq!(
            launcher_runtime_dir(Path::new("/data"), "x64"),
            PathBuf::from("/data/runtime/x64")
        );
    }
}
