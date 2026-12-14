//! Classpath and native library extraction.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use super::manifest::{Library, is_library_compatible};

/// One native jar to unpack before the game starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeJob {
    pub jar: PathBuf,
    /// Entries whose name contains any of these are skipped.
    pub exclude: Vec<String>,
    /// 1.19+ natives drop the entry's directories.
    pub flatten: bool,
}

static NATIVES_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r".+:natives-([^-]+)(?:-(.+))?").unwrap());

/// Splits the vanilla libraries into classpath entries (keyed by
/// `group:artifact`) and native jars.
pub fn resolve_mojang_libraries(
    libraries: &[Library],
    lib_dir: &Path,
    mojang_os: &str,
    arch: &str,
) -> (IndexMap<String, PathBuf>, Vec<NativeJob>) {
    let mut classpath = IndexMap::new();
    let mut natives = Vec::new();
    for lib in libraries {
        if !is_library_compatible(lib.rules.as_deref(), lib.natives.as_ref(), mojang_os) {
            continue;
        }
        if let Some(map) = &lib.natives {
            // Pre-1.19 natives: a classifier jar per OS.
            let Some(key) = map.get(mojang_os) else {
                continue;
            };
            let key = key.replace("${arch}", &arch.replacen('x', "", 1));
            let Some(artifact) = lib.downloads.classifiers.get(&key) else {
                tracing::warn!("Native classifier {key} missing for {}", lib.name);
                continue;
            };
            let exclude = lib
                .extract
                .as_ref()
                .map_or_else(|| vec!["META-INF/".into()], |e| e.exclude.clone());
            natives.push(NativeJob {
                jar: lib_dir.join(&artifact.path),
                exclude,
                flatten: false,
            });
        } else if lib.name.contains("natives-") {
            // 1.19+ natives: separate libraries named `…:natives-<os>[-<arch>]`.
            let lib_arch = NATIVES_NAME
                .captures(&lib.name)
                .and_then(|c| c.get(2).map(|m| m.as_str().to_owned()))
                .unwrap_or_else(|| "x64".into());
            if lib_arch != arch {
                continue;
            }
            let Some(artifact) = &lib.downloads.artifact else {
                continue;
            };
            let exclude = lib.extract.as_ref().map_or_else(
                || vec!["META-INF/".into(), ".git".into(), ".sha1".into()],
                |e| e.exclude.clone(),
            );
            natives.push(NativeJob {
                jar: lib_dir.join(&artifact.path),
                exclude,
                flatten: true,
            });
        } else {
            let Some(artifact) = &lib.downloads.artifact else {
                tracing::warn!("Library {} has no artifact, skipped", lib.name);
                continue;
            };
            let key = lib
                .name
                .rsplit_once(':')
                .map_or(lib.name.as_str(), |(k, _)| k);
            classpath.insert(key.to_owned(), lib_dir.join(&artifact.path));
        }
    }
    (classpath, natives)
}

/// Unpacks native jars into `dir`.
///
/// Done synchronously before the JVM starts, with parent directories
/// created.
pub fn extract_natives(jobs: &[NativeJob], dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for job in jobs {
        if let Err(e) = extract_one(job, dir) {
            tracing::error!(
                "Error while extracting native library {}: {e}",
                job.jar.display()
            );
        }
    }
    Ok(())
}

fn extract_one(job: &NativeJob, dir: &Path) -> std::io::Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(&job.jar)?).map_err(std::io::Error::other)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(std::io::Error::other)?;
        let name = entry.name().map_err(std::io::Error::other)?.into_owned();
        if name.ends_with('/') || job.exclude.iter().any(|ex| name.contains(ex.as_str())) {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out = if job.flatten {
            match rel.file_name() {
                Some(file) => dir.join(file),
                None => continue,
            }
        } else {
            dir.join(rel)
        };
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        std::fs::write(out, data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn libs(json: serde_json::Value) -> Vec<Library> {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn splits_classpath_and_natives() {
        let list = libs(serde_json::json!([
            {"name": "com.google.guava:guava:21.0", "downloads": {"artifact": {"path": "g/guava.jar"}}},
            {"name": "org.lwjgl.lwjgl:lwjgl-platform:2.9.4", "natives": {"linux": "natives-linux", "windows": "natives-windows-${arch}"},
             "downloads": {"classifiers": {"natives-linux": {"path": "l/linux.jar"}, "natives-windows-64": {"path": "l/win64.jar"}}},
             "extract": {"exclude": ["META-INF/"]}},
            {"name": "org.lwjgl:lwjgl:3.3.1:natives-linux", "downloads": {"artifact": {"path": "l/n-linux.jar"}}},
            {"name": "org.lwjgl:lwjgl:3.3.1:natives-linux-arm64", "downloads": {"artifact": {"path": "l/n-arm.jar"}}},
            {"name": "org.lwjgl:lwjgl:3.3.1:natives-windows-x86", "downloads": {"artifact": {"path": "l/n-x86.jar"}}},
            {"name": "ca.weblite:java-objc-bridge:1.1", "rules": [{"action": "allow", "os": {"name": "osx"}}],
             "downloads": {"artifact": {"path": "osx.jar"}}}
        ]));
        let (cp, natives) = resolve_mojang_libraries(&list, Path::new("/lib"), "linux", "x64");
        assert_eq!(
            cp,
            IndexMap::from([(
                "com.google.guava:guava".to_string(),
                PathBuf::from("/lib/g/guava.jar")
            )])
        );
        assert_eq!(natives.len(), 2);
        assert_eq!(natives[0].jar, PathBuf::from("/lib/l/linux.jar"));
        assert!(!natives[0].flatten);
        assert_eq!(natives[1].jar, PathBuf::from("/lib/l/n-linux.jar"));
        assert_eq!(natives[1].exclude, ["META-INF/", ".git", ".sha1"]);

        let (_, natives) = resolve_mojang_libraries(&list, Path::new("/lib"), "windows", "x64");
        assert_eq!(natives[0].jar, PathBuf::from("/lib/l/win64.jar"));
        let (_, natives) = resolve_mojang_libraries(&list, Path::new("/lib"), "linux", "arm64");
        assert_eq!(
            natives.iter().map(|n| n.jar.clone()).collect::<Vec<_>>(),
            [
                Path::new("/lib").join("l").join("linux.jar"),
                Path::new("/lib").join("l").join("n-arm.jar")
            ]
        );
    }

    #[test]
    fn extracts_natives_with_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let jar = tmp.path().join("n.jar");
        let mut zip = zip::ZipWriter::new(File::create(&jar).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for name in [
            "META-INF/MANIFEST.MF",
            "linux/x64/org/lwjgl/liblwjgl.so",
            "liblwjgl.so.sha1",
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();

        let out = tmp.path().join("flat");
        let job = NativeJob {
            jar: jar.clone(),
            exclude: vec!["META-INF/".into(), ".sha1".into()],
            flatten: true,
        };
        extract_natives(&[job], &out).unwrap();
        assert!(out.join("liblwjgl.so").exists());
        assert!(!out.join("liblwjgl.so.sha1").exists());
        assert!(!out.join("MANIFEST.MF").exists());

        let out = tmp.path().join("tree");
        let job = NativeJob {
            jar,
            exclude: vec!["META-INF/".into()],
            flatten: false,
        };
        extract_natives(&[job], &out).unwrap();
        assert!(out.join("linux/x64/org/lwjgl/liblwjgl.so").exists());
    }
}
