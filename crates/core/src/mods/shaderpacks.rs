//! Shaderpacks of a server instance.
//!
//! `inst_dir` is `<instanceDir>/<serverId>`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Folder of shaderpacks inside the instance.
pub const SHADER_DIR: &str = "shaderpacks";
/// File that stores the selected pack.
pub const SHADER_CONFIG: &str = "optionsshaders.txt";
/// Name of the "no shaderpack" entry.
pub const SHADER_OFF: &str = "OFF";

static ZIP_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+)\.zip$").unwrap());
/// `.` stops at `\n` and `\r`, so a CRLF line ends before `\r`.
static OPTION_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"shaderPack=([^\r\n]+)").unwrap());

/// A shaderpack entry for the settings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shaderpack {
    /// File name, or `OFF`.
    pub full_name: String,
    /// Display name.
    pub name: String,
}

/// `OFF` first, then every `*.zip` entry of `shaderpacks/` in directory order.
pub fn scan_for_shaderpacks(inst_dir: &Path) -> Vec<Shaderpack> {
    let mut out = vec![Shaderpack {
        full_name: SHADER_OFF.into(),
        name: "Off (Default)".into(),
    }];
    let Ok(entries) = std::fs::read_dir(inst_dir.join(SHADER_DIR)) else {
        return out;
    };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        if let Some(caps) = ZIP_REGEX.captures(&file) {
            let name = caps[1].to_owned();
            out.push(Shaderpack {
                full_name: file,
                name,
            });
        }
    }
    out
}

/// The selected pack from `optionsshaders.txt`, or `OFF` without the file.
/// Creates `inst_dir`.
pub fn get_enabled_shaderpack(inst_dir: &Path) -> io::Result<String> {
    std::fs::create_dir_all(inst_dir)?;
    let path = inst_dir.join(SHADER_CONFIG);
    if !path.exists() {
        return Ok(SHADER_OFF.into());
    }
    let text = std::fs::read_to_string(&path)?;
    match OPTION_REGEX.captures(&text) {
        Some(caps) => Ok(caps[1].to_owned()),
        None => {
            tracing::warn!("WARNING: Shaderpack regex failed.");
            Ok(SHADER_OFF.into())
        }
    }
}

/// Stores the selected pack. Creates `inst_dir`.
///
/// A file without a `shaderPack=` line gets one appended.
pub fn set_enabled_shaderpack(inst_dir: &Path, pack: &str) -> io::Result<()> {
    std::fs::create_dir_all(inst_dir)?;
    let path = inst_dir.join(SHADER_CONFIG);
    let line = format!("shaderPack={pack}");
    let text = if path.exists() {
        let text = std::fs::read_to_string(&path)?;
        if OPTION_REGEX.is_match(&text) {
            OPTION_REGEX
                .replace(&text, regex::NoExpand(&line))
                .into_owned()
        } else if text.is_empty() || text.ends_with('\n') {
            format!("{text}{line}")
        } else {
            format!("{text}\n{line}")
        }
    } else {
        line
    };
    std::fs::write(path, text)
}

/// Moves dropped `*.zip` files into `shaderpacks/`; other files are ignored.
/// Returns the files that were skipped because a pack with that name exists.
///
/// Existing names are skipped; the rest are still moved.
pub fn add_shaderpacks(files: &[PathBuf], inst_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let dir = inst_dir.join(SHADER_DIR);
    std::fs::create_dir_all(&dir)?;
    let mut skipped = Vec::new();
    for file in files {
        let Some(name) = file.file_name() else {
            continue;
        };
        if !ZIP_REGEX.is_match(&name.to_string_lossy()) {
            continue;
        }
        let dest = dir.join(name);
        if dest.exists() {
            tracing::warn!("Shaderpack {} already exists.", dest.display());
            skipped.push(file.clone());
            continue;
        }
        if std::fs::rename(file, &dest).is_err() {
            // Different filesystem: copy, then remove the source.
            std::fs::copy(file, &dest)?;
            std::fs::remove_file(file)?;
        }
    }
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_shaderpacks() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path().join("srv");
        assert_eq!(scan_for_shaderpacks(&inst).len(), 1);
        std::fs::create_dir_all(inst.join(SHADER_DIR).join("Dir.zip")).unwrap();
        std::fs::write(inst.join(SHADER_DIR).join("Complementary.zip"), "").unwrap();
        std::fs::write(inst.join(SHADER_DIR).join("readme.txt"), "").unwrap();
        std::fs::write(inst.join(SHADER_DIR).join("upper.ZIP"), "").unwrap();
        let mut packs = scan_for_shaderpacks(&inst);
        assert_eq!(
            packs[0],
            Shaderpack {
                full_name: "OFF".into(),
                name: "Off (Default)".into()
            }
        );
        packs[1..].sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = packs
            .iter()
            .map(|p| (p.full_name.as_str(), p.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("OFF", "Off (Default)"),
                ("Complementary.zip", "Complementary"),
                ("Dir.zip", "Dir")
            ]
        );
    }

    #[test]
    fn gets_and_sets_the_enabled_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path().join("srv");
        assert_eq!(get_enabled_shaderpack(&inst).unwrap(), "OFF");
        assert!(inst.is_dir());

        set_enabled_shaderpack(&inst, "A.zip").unwrap();
        assert_eq!(
            std::fs::read_to_string(inst.join(SHADER_CONFIG)).unwrap(),
            "shaderPack=A.zip"
        );
        assert_eq!(get_enabled_shaderpack(&inst).unwrap(), "A.zip");

        std::fs::write(
            inst.join(SHADER_CONFIG),
            "x=1\r\nshaderPack=Old.zip\r\ny=2\r\n",
        )
        .unwrap();
        assert_eq!(get_enabled_shaderpack(&inst).unwrap(), "Old.zip");
        set_enabled_shaderpack(&inst, "$1 New.zip").unwrap();
        assert_eq!(
            std::fs::read_to_string(inst.join(SHADER_CONFIG)).unwrap(),
            "x=1\r\nshaderPack=$1 New.zip\r\ny=2\r\n"
        );

        std::fs::write(inst.join(SHADER_CONFIG), "x=1\n").unwrap();
        assert_eq!(get_enabled_shaderpack(&inst).unwrap(), "OFF");
        set_enabled_shaderpack(&inst, "B.zip").unwrap();
        assert_eq!(
            std::fs::read_to_string(inst.join(SHADER_CONFIG)).unwrap(),
            "x=1\nshaderPack=B.zip"
        );
    }

    #[test]
    fn adds_dropped_shaderpacks() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path().join("srv");
        let drop = tmp.path().join("drop");
        std::fs::create_dir_all(&drop).unwrap();
        for f in ["a.zip", "b.zip", "c.txt"] {
            std::fs::write(drop.join(f), f).unwrap();
        }
        std::fs::create_dir_all(inst.join(SHADER_DIR)).unwrap();
        std::fs::write(inst.join(SHADER_DIR).join("a.zip"), "old").unwrap();
        let files: Vec<PathBuf> = ["a.zip", "b.zip", "c.txt"]
            .iter()
            .map(|f| drop.join(f))
            .collect();
        let skipped = add_shaderpacks(&files, &inst).unwrap();
        assert_eq!(skipped, [drop.join("a.zip")]);
        assert_eq!(
            std::fs::read_to_string(inst.join(SHADER_DIR).join("a.zip")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(inst.join(SHADER_DIR).join("b.zip")).unwrap(),
            "b.zip"
        );
        assert!(!drop.join("b.zip").exists());
        assert!(drop.join("c.txt").exists());
    }
}
