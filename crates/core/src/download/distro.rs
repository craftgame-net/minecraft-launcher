//! Distribution index processor.

use std::io::Read;
use std::path::Path;

use serde_json::Value;

use super::{Asset, HashAlgo, SyncError, validate_local_file};
use crate::distribution::platform::mc_version_at_least;
use crate::distribution::{Distribution, ModuleType, Server, join_within};

fn server<'a>(distribution: &'a Distribution, server_id: &str) -> Result<&'a Server, SyncError> {
    distribution
        .server_by_id(server_id)
        .ok_or_else(|| SyncError::InvalidServer(server_id.to_owned()))
}

/// Hash check of every module (the strongest declared hash, MD5 when it is
/// the only one) of the server, depth-first pre-order,
/// whatever its type, `required` flag or user toggle.
pub async fn validate_distribution(
    distribution: &Distribution,
    server_id: &str,
) -> Result<Vec<Asset>, SyncError> {
    let server = server(distribution, server_id)?;
    let mut out = Vec::new();
    for module in server.all_modules() {
        let (algo, hash) = match module.artifact.strongest_hash() {
            Some((algo, hash)) => (algo, Some(hash)),
            None => (HashAlgo::Md5, None),
        };
        if !validate_local_file(&module.path, algo, hash).await {
            out.push(Asset {
                id: module.id.clone(),
                hash: hash.map(str::to_owned),
                algo,
                size: module.artifact.size,
                url: module.artifact.url.clone(),
                path: module.path.clone(),
            });
        }
    }
    Ok(out)
}

/// `isForgeGradle3`: MC 1.13+, or Forge build above 14.23.5.2847.
pub fn is_forge_gradle3(mc_version: &str, forge_version: &str) -> Result<bool, SyncError> {
    if mc_version_at_least("1.13", mc_version) {
        return Ok(true);
    }
    let build = forge_version
        .split('-')
        .nth(1)
        .ok_or(SyncError::ForgeVersionComplex)?;
    const MIN: [u64; 4] = [14, 23, 5, 2847];
    for (i, part) in build.split('.').enumerate() {
        let Some(&min) = MIN.get(i) else { break };
        // A part that is not a number counts as equal.
        let Ok(v) = part.parse::<u64>() else { continue };
        if v > min {
            return Ok(true);
        }
        if v < min {
            return Ok(false);
        }
    }
    Ok(false)
}

/// Mod loader version JSON of the server (`loadModLoaderVersionJson`).
///
/// Fabric and ForgeGradle 3 loaders read their `VersionManifest`
/// submodule. Legacy Forge extracts `version.json` from the loader jar and
/// writes it to `versions/<id>/<id>.json`.
pub async fn load_mod_loader_version_json(
    distribution: &Distribution,
    server_id: &str,
    common_dir: &Path,
) -> Result<Value, SyncError> {
    let server = server(distribution, server_id)?;
    let loader = server
        .modules
        .iter()
        .find(|m| {
            matches!(
                m.module_type,
                ModuleType::ForgeHosted | ModuleType::Forge | ModuleType::Fabric
            )
        })
        .ok_or(SyncError::NoModLoader)?;
    let forge_version = loader
        .maven
        .as_ref()
        .and_then(|m| m.version.as_deref())
        .unwrap_or("");
    if loader.module_type == ModuleType::Fabric
        || is_forge_gradle3(&server.minecraft_version, forge_version)?
    {
        let manifest = loader
            .sub_modules
            .iter()
            .find(|m| m.module_type == ModuleType::VersionManifest)
            .ok_or(SyncError::NoVersionManifestModule)?;
        let bytes = tokio::fs::read(&manifest.path)
            .await
            .map_err(|e| SyncError::io(format!("Failed to read {}", manifest.path.display()), e))?;
        return serde_json::from_slice(&bytes).map_err(|e| SyncError::LoadFailure {
            path: manifest.path.display().to_string(),
            message: e.to_string(),
        });
    }
    let jar = loader.path.clone();
    let data: Value = tokio::task::spawn_blocking(move || read_forge_version_json(&jar))
        .await
        .map_err(|e| SyncError::Other(e.to_string()))??;
    let id = data
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("undefined");
    let path = join_within(&common_dir.join("versions"), &format!("{id}/{id}.json"))
        .ok_or_else(|| SyncError::UnsafePath(id.to_owned()))?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| SyncError::io(format!("Failed to create {}", parent.display()), e))?;
    }
    let mut text = serde_json::to_string(&data).map_err(|e| SyncError::Other(e.to_string()))?;
    text.push('\n');
    tokio::fs::write(&path, text)
        .await
        .map_err(|e| SyncError::io(format!("Failed to write {}", path.display()), e))?;
    Ok(data)
}

fn read_forge_version_json(jar: &Path) -> Result<Value, SyncError> {
    let file = std::fs::File::open(jar)
        .map_err(|e| SyncError::io(format!("Failed to open {}", jar.display()), e))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| SyncError::Other(format!("Failed to read {}: {e}", jar.display())))?;
    let mut entry = zip
        .by_name("version.json")
        .map_err(|e| SyncError::Other(format!("No version.json in {}: {e}", jar.display())))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|e| SyncError::io(format!("Failed to read {}", jar.display()), e))?;
    serde_json::from_str(&text).map_err(|e| SyncError::LoadFailure {
        path: format!("{}!version.json", jar.display()),
        message: e.to_string(),
    })
}

/// `postDownload` of the distribution processor.
///
/// A server without a mod loader (vanilla) is not an error here.
/// Launch still needs a loader.
pub async fn post_download(
    distribution: &Distribution,
    server_id: &str,
    common_dir: &Path,
) -> Result<(), SyncError> {
    match load_mod_loader_version_json(distribution, server_id, common_dir).await {
        Ok(_) | Err(SyncError::NoModLoader) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::hash_bytes;
    use serde_json::json;
    use std::io::Write;

    fn distro(common: &Path, modules: Value, mc: &str) -> Distribution {
        let raw = json!({"servers": [{"id": "s", "address": "h", "minecraftVersion": mc, "modules": modules}]});
        Distribution::from_value(raw, common, &common.join("../instances")).unwrap()
    }

    #[test]
    fn forge_gradle3_boundaries() {
        assert!(!is_forge_gradle3("1.12.2", "1.12.2-14.23.5.2847").unwrap());
        assert!(is_forge_gradle3("1.12.2", "1.12.2-14.23.5.2848").unwrap());
        assert!(!is_forge_gradle3("1.12.2", "1.12.2-14.22.9.9999").unwrap());
        assert!(is_forge_gradle3("1.13", "anything").unwrap());
        assert!(is_forge_gradle3("26.3", "").unwrap());
        assert!(matches!(
            is_forge_gradle3("1.12.2", "14.23.5"),
            Err(SyncError::ForgeVersionComplex)
        ));
    }

    #[tokio::test]
    async fn validates_modules_recursively() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let md5 = hash_bytes(b"ok", HashAlgo::Md5);
        let d = distro(
            &common,
            json!([
                {"id": "g:top:1", "type": "Library", "artifact": {"size": 2, "url": "u1", "MD5": md5},
                 "subModules": [
                    {"id": "g:sub:1", "type": "Library", "artifact": {"size": 3, "url": "u2", "MD5": md5}},
                    {"id": "nohash.txt", "type": "File", "artifact": {"size": 4, "url": "u3", "path": "nohash.txt"}}
                 ]},
                {"id": "g:opt:1", "type": "FabricMod", "required": {"value": false, "def": false},
                 "artifact": {"size": 5, "url": "u4"}}
            ]),
            "1.20.1",
        );
        let ids = |v: Vec<Asset>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        let all = validate_distribution(&d, "s").await.unwrap();
        assert_eq!(all[1].size, 3);
        assert_eq!(all[1].algo, HashAlgo::Md5);
        assert_eq!(ids(all), ["g:top:1", "g:sub:1", "nohash.txt", "g:opt:1"]);

        // Valid hash, and a file without MD5 that only has to exist.
        let top = &d.servers[0].modules[0];
        std::fs::create_dir_all(top.path.parent().unwrap()).unwrap();
        std::fs::write(&top.path, "ok").unwrap();
        let nohash = &top.sub_modules[1].path;
        std::fs::create_dir_all(nohash.parent().unwrap()).unwrap();
        std::fs::write(nohash, "anything").unwrap();
        // Wrong content for the submodule.
        let sub = &top.sub_modules[0].path;
        std::fs::create_dir_all(sub.parent().unwrap()).unwrap();
        std::fs::write(sub, "bad").unwrap();
        assert_eq!(
            ids(validate_distribution(&d, "s").await.unwrap()),
            ["g:sub:1", "g:opt:1"]
        );

        assert!(matches!(
            validate_distribution(&d, "x").await,
            Err(SyncError::InvalidServer(_))
        ));
    }

    #[tokio::test]
    async fn strongest_declared_hash_is_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let s256 = hash_bytes(b"ok", HashAlgo::Sha256);
        let s512 = hash_bytes(b"ok", HashAlgo::Sha512);
        let d = distro(
            &common,
            json!([
                {"id": "a.txt", "type": "File",
                 "artifact": {"size": 1, "url": "u", "path": "a.txt", "SHA256": s256, "MD5": "00"}},
                {"id": "b.txt", "type": "File",
                 "artifact": {"size": 1, "url": "u", "path": "b.txt", "sha512": s512, "SHA256": "11".repeat(32)}}
            ]),
            "1.20.1",
        );
        let all = validate_distribution(&d, "s").await.unwrap();
        assert_eq!(
            (all[0].algo, all[1].algo),
            (HashAlgo::Sha256, HashAlgo::Sha512)
        );
        assert_eq!(all[0].hash.as_deref(), Some(s256.as_str()));
        for m in &d.servers[0].modules {
            std::fs::create_dir_all(m.path.parent().unwrap()).unwrap();
            std::fs::write(&m.path, "ok").unwrap();
        }
        // MD5 "00" is ignored next to SHA-256; SHA-512 wins over a wrong SHA-256.
        assert!(validate_distribution(&d, "s").await.unwrap().is_empty());
        std::fs::write(&d.servers[0].modules[1].path, "changed").unwrap();
        let bad = validate_distribution(&d, "s").await.unwrap();
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].id, "b.txt");

        // A malformed strong hash is rejected when the index is parsed.
        let raw = json!({"servers": [{"id": "s", "address": "h", "minecraftVersion": "1.20.1",
            "modules": [{"id": "c.txt", "type": "File",
                "artifact": {"size": 1, "url": "u", "path": "c.txt", "SHA256": "abc"}}]}]});
        let err = Distribution::from_value(raw, &common, &common).unwrap_err();
        assert!(err.0.contains("invalid SHA256"), "{err}");
    }

    #[tokio::test]
    async fn loads_fabric_version_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let d = distro(
            &common,
            json!([{"id": "net.fabricmc:fabric-loader:0.20.1", "type": "Fabric", "artifact": {"url": "u"},
            "subModules": [
                {"id": "org.ow2.asm:asm:9.10.1", "type": "Library", "artifact": {"url": "u"}},
                {"id": "26.3-fabric-0.20.1", "type": "VersionManifest", "artifact": {"url": "u"}}
            ]}]),
            "26.3",
        );
        let path = common.join("versions/26.3-fabric-0.20.1/26.3-fabric-0.20.1.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"id":"26.3-fabric-0.20.1"}"#).unwrap();
        let v = load_mod_loader_version_json(&d, "s", &common)
            .await
            .unwrap();
        assert_eq!(v["id"], "26.3-fabric-0.20.1");
    }

    #[tokio::test]
    async fn mod_loader_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let vanilla = distro(
            &common,
            json!([{"id": "g:a:1", "type": "Library", "artifact": {"url": "u"}}]),
            "1.20.1",
        );
        assert!(matches!(
            load_mod_loader_version_json(&vanilla, "s", &common).await,
            Err(SyncError::NoModLoader)
        ));
        post_download(&vanilla, "s", &common).await.unwrap();
        let no_manifest = distro(
            &common,
            json!([{"id": "net.fabricmc:fabric-loader:1", "type": "Fabric", "artifact": {"url": "u"}}]),
            "1.20.1",
        );
        assert!(matches!(
            load_mod_loader_version_json(&no_manifest, "s", &common).await,
            Err(SyncError::NoVersionManifestModule)
        ));
    }

    #[tokio::test]
    async fn extracts_legacy_forge_version_json() {
        let tmp = tempfile::tempdir().unwrap();
        let common = tmp.path().join("common");
        let d = distro(
            &common,
            json!([{"id": "net.minecraftforge:forge:1.12.2-14.23.5.2847", "type": "ForgeHosted", "artifact": {"url": "u"}}]),
            "1.12.2",
        );
        let jar = &d.servers[0].modules[0].path;
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(jar).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("version.json", opts).unwrap();
        zip.write_all(br#"{ "id": "1.12.2-forge" }"#).unwrap();
        zip.finish().unwrap();

        let v = load_mod_loader_version_json(&d, "s", &common)
            .await
            .unwrap();
        assert_eq!(v["id"], "1.12.2-forge");
        let written =
            std::fs::read_to_string(common.join("versions/1.12.2-forge/1.12.2-forge.json"))
                .unwrap();
        assert_eq!(written, "{\"id\":\"1.12.2-forge\"}\n");
    }
}
