//! Offline tests with a fake transport.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha512};

use super::*;
use crate::http::HttpError;

type Handler = Box<dyn Fn(&str, &str, Option<&Value>) -> Option<String> + Send + Sync>;

/// Routes by `(method, url)`; downloads come from `files`.
struct Fake {
    handler: Handler,
    files: HashMap<String, Vec<u8>>,
    log: Mutex<Vec<String>>,
}

impl Fake {
    fn not_found(url: &str) -> HttpError {
        HttpError::Status {
            code: 404,
            message: "Not Found".into(),
            body: None,
            url: url.into(),
        }
    }
}

impl Transport for Fake {
    async fn get_text(&self, url: &str) -> crate::http::Result<String> {
        self.log.lock().unwrap().push(format!("GET {url}"));
        (self.handler)("GET", url, None).ok_or_else(|| Self::not_found(url))
    }
    async fn post_json(&self, url: &str, body: &Value) -> crate::http::Result<String> {
        self.log.lock().unwrap().push(format!("POST {url}"));
        (self.handler)("POST", url, Some(body)).ok_or_else(|| Self::not_found(url))
    }
    async fn download(
        &self,
        url: &str,
        dest: &Path,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Downloaded> {
        let bytes = self.files.get(url).ok_or_else(|| Self::not_found(url))?;
        std::fs::write(dest, bytes).unwrap();
        on_progress(bytes.len() as u64, bytes.len() as u64);
        Ok(Downloaded {
            size: bytes.len() as u64,
            sha512: sha(bytes),
        })
    }
}

fn sha(b: &[u8]) -> String {
    hex::encode(Sha512::digest(b))
}

fn target() -> Target {
    Target {
        game_version: "1.20.1".into(),
        loader: "fabric".into(),
    }
}

fn version(id: &str, project: &str, file: &str, bytes: &[u8], deps: Value) -> Value {
    json!({
        "id": id, "project_id": project, "name": format!("{project} {id}"),
        "version_number": "1.0", "game_versions": ["1.20.1"], "loaders": ["fabric"],
        "version_type": "release", "date_published": "2024-01-01T00:00:00Z",
        "files": [{"hashes": {"sha512": sha(bytes)}, "url": format!("https://cdn.modrinth.com/data/{project}/{file}"),
                   "filename": file, "primary": true, "size": bytes.len()}],
        "dependencies": deps,
    })
}

const SODIUM: &[u8] = b"sodium-jar";
const LIB: &[u8] = b"lib-jar";

/// Sodium requires Lib (by project id); Lib requires Sodium (a cycle).
fn fake() -> Fake {
    let sodium = version(
        "v-sodium",
        "sodium",
        "sodium.jar",
        SODIUM,
        json!([{"project_id": "lib", "dependency_type": "required"},
               {"project_id": "opt", "dependency_type": "optional"}]),
    );
    let lib = version(
        "v-lib",
        "lib",
        "lib.jar",
        LIB,
        json!([{"project_id": "sodium", "dependency_type": "required"}]),
    );
    let (s2, l2) = (sodium.clone(), lib.clone());
    let mut files = HashMap::new();
    files.insert(
        "https://cdn.modrinth.com/data/sodium/sodium.jar".into(),
        SODIUM.to_vec(),
    );
    files.insert(
        "https://cdn.modrinth.com/data/lib/lib.jar".into(),
        LIB.to_vec(),
    );
    let handler: Handler = Box::new(move |method, url, body| {
        if method == "POST" && url.ends_with("/version_files") {
            let hashes = body.unwrap()["hashes"].as_array().unwrap().clone();
            let mut out = serde_json::Map::new();
            for h in hashes {
                if h == sha(SODIUM) {
                    out.insert(sha(SODIUM), s2.clone());
                }
            }
            return Some(Value::Object(out).to_string());
        }
        if method == "POST" && url.ends_with("/version_files/update") {
            let mut newer = l2.clone();
            newer["id"] = json!("v-lib-2");
            return Some(json!({ sha(LIB): newer }).to_string());
        }
        if url.contains("/project/sodium/version") {
            return Some(json!([s2.clone()]).to_string());
        }
        if url.contains("/project/lib/version") {
            return Some(json!([l2.clone()]).to_string());
        }
        if url.ends_with("/project/sodium") {
            return Some(json!({"id": "sodium", "slug": "sodium", "title": "Sodium", "icon_url": "https://cdn.modrinth.com/data/sodium/icon.png"}).to_string());
        }
        None
    });
    Fake {
        handler,
        files,
        log: Mutex::default(),
    }
}

fn manager(dir: &Path) -> ModManager<Fake> {
    ModManager::new(ModrinthClient::new(fake()), dir.to_path_buf())
}

#[tokio::test]
async fn search_builds_facets_and_parses() {
    let t = Fake {
        handler: Box::new(|_, url, _| {
            assert!(
                url.starts_with("https://api.modrinth.com/v2/search?query=sod+ium"),
                "{url}"
            );
            assert!(url.contains("limit=100"));
            let facets = url::Url::parse(url)
                .unwrap()
                .query_pairs()
                .find(|(k, _)| k == "facets")
                .unwrap()
                .1
                .into_owned();
            assert_eq!(
                facets,
                r#"[["project_type:mod"],["versions:1.20.1"],["categories:fabric"]]"#
            );
            Some(
                json!({"hits": [{"project_id": "p", "slug": "s", "title": "T"}],
                        "offset": 0, "limit": 100, "total_hits": 1})
                .to_string(),
            )
        }),
        files: HashMap::new(),
        log: Mutex::default(),
    };
    let c = ModrinthClient::new(t);
    let r = c
        .search(&SearchQuery {
            query: "sod ium".into(),
            game_version: Some("1.20.1".into()),
            loader: Some("fabric".into()),
            limit: 500,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(r.hits[0].project_id, "p");
}

#[test]
fn pick_best_prefers_release_then_newest() {
    let v = |id: &str, ty: &str, date: &str| -> Version {
        serde_json::from_value(json!({"id": id, "project_id": "p", "version_number": "1",
            "version_type": ty, "date_published": date}))
        .unwrap()
    };
    let all = [
        v("old", "release", "2023"),
        v("new-beta", "beta", "2025"),
        v("new", "release", "2024"),
    ];
    assert_eq!(pick_best(&all).unwrap().id, "new");
    assert!(pick_best(&[]).is_none());
}

#[tokio::test]
async fn resolve_follows_required_deps_and_survives_cycles() {
    let c = ModrinthClient::new(fake());
    let plan = c
        .resolve("sodium", &target(), &Default::default(), false)
        .await
        .unwrap();
    let ids: Vec<_> = plan.iter().map(|p| p.version.project_id.as_str()).collect();
    assert_eq!(ids, ["lib", "sodium"]);
    assert!(plan[0].as_dependency && !plan[1].as_dependency);
    assert_eq!(plan[1].requires, ["lib"]);

    let installed = ["lib".to_owned()].into();
    let plan = c
        .resolve("sodium", &target(), &installed, false)
        .await
        .unwrap();
    assert_eq!(plan.len(), 1);
}

#[tokio::test]
async fn install_writes_files_and_registry_then_uninstall_prunes() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let mut seen = Vec::new();
    let done = m
        .install("sodium", &target(), &mut |p| {
            seen.push((p.file_name.clone(), p.index, p.count))
        })
        .await
        .unwrap();
    assert_eq!(done.len(), 2);
    assert_eq!(
        std::fs::read(tmp.path().join("mods/sodium.jar")).unwrap(),
        SODIUM
    );
    assert!(!tmp.path().join("mods/sodium.jar.part").exists());
    assert_eq!(seen[0], ("lib.jar".to_owned(), 0, 2));

    let reg = Registry::load(tmp.path()).unwrap();
    assert_eq!(reg.get("sodium").unwrap().title, "Sodium");
    assert_eq!(
        reg.get("sodium").unwrap().icon_url.as_deref(),
        Some("https://cdn.modrinth.com/data/sodium/icon.png")
    );
    assert!(!reg.get("sodium").unwrap().dependency);
    assert!(reg.get("lib").unwrap().dependency);
    assert_eq!(m.dependents_of("lib").unwrap().len(), 1);

    let removed = m.uninstall("sodium").unwrap();
    assert_eq!(removed.len(), 2);
    assert!(!tmp.path().join("mods/sodium.jar").exists());
    assert!(!tmp.path().join("mods/lib.jar").exists());
    assert!(Registry::load(tmp.path()).unwrap().mods.is_empty());
    assert!(matches!(
        m.uninstall("sodium"),
        Err(ModrinthError::NotInstalled(_))
    ));
}

#[tokio::test]
async fn explicit_install_of_a_dependency_keeps_it_on_uninstall() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    m.install("sodium", &target(), &mut |_| {}).await.unwrap();
    m.install("lib", &target(), &mut |_| {}).await.unwrap();
    assert!(
        !Registry::load(tmp.path())
            .unwrap()
            .get("lib")
            .unwrap()
            .dependency
    );
    m.uninstall("sodium").unwrap();
    assert!(tmp.path().join("mods/lib.jar").exists());
}

#[tokio::test]
async fn install_rejects_hash_mismatch_foreign_file_and_bad_url() {
    let tmp = tempfile::tempdir().unwrap();
    // Foreign jar with the same name is never overwritten.
    std::fs::create_dir_all(tmp.path().join("mods")).unwrap();
    std::fs::write(tmp.path().join("mods/lib.jar"), b"mine").unwrap();
    let m = manager(tmp.path());
    let err = m
        .install("sodium", &target(), &mut |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, ModrinthError::AlreadyExists(_)), "{err}");
    assert_eq!(
        std::fs::read(tmp.path().join("mods/lib.jar")).unwrap(),
        b"mine"
    );

    // Tampered download.
    let tmp = tempfile::tempdir().unwrap();
    let mut f = fake();
    f.files.insert(
        "https://cdn.modrinth.com/data/sodium/sodium.jar".into(),
        b"evil".to_vec(),
    );
    let m = ModManager::new(ModrinthClient::new(f), tmp.path().to_path_buf());
    let err = m.install("lib", &target(), &mut |_| {}).await.unwrap_err();
    assert!(
        matches!(
            err,
            ModrinthError::SizeMismatch { .. } | ModrinthError::HashMismatch { .. }
        ),
        "{err}"
    );
    assert!(!tmp.path().join("mods/sodium.jar").exists());
    assert!(!tmp.path().join("mods/sodium.jar.part").exists());
}

#[test]
fn file_names_are_checked() {
    for bad in ["../x.jar", "a/b.jar", "x.zip", "", ".."] {
        assert!(registry::check_file_name(bad).is_err(), "{bad}");
    }
    assert!(registry::check_file_name("ok-1.0.jar").is_ok());
}

#[tokio::test]
async fn update_replaces_file_and_keeps_disabled_state() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    m.install("lib", &target(), &mut |_| {}).await.unwrap();
    // Pretend an older file is installed under another name, disabled.
    let mut reg = Registry::load(tmp.path()).unwrap();
    let mut e = reg.get("lib").unwrap().clone();
    e.file_name = "lib-old.jar".into();
    e.version_id = "v-old".into();
    reg.upsert(e);
    reg.save(tmp.path()).unwrap();
    std::fs::rename(
        tmp.path().join("mods/lib.jar"),
        tmp.path().join("mods/lib-old.jar.disabled"),
    )
    .unwrap();

    m.update("lib", &target(), &mut |_| {}).await.unwrap();
    assert!(tmp.path().join("mods/lib.jar.disabled").exists());
    assert!(!tmp.path().join("mods/lib-old.jar.disabled").exists());
    assert_eq!(
        Registry::load(tmp.path())
            .unwrap()
            .get("lib")
            .unwrap()
            .file_name,
        "lib.jar"
    );
}

#[tokio::test]
async fn check_updates_reports_newer_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    m.install("lib", &target(), &mut |_| {}).await.unwrap();
    let ups = m.check_updates(&target()).await.unwrap();
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0].latest.id, "v-lib-2");
    assert_eq!(ups[0].installed.project_id, "lib");
}

#[tokio::test]
async fn scan_classifies_every_jar() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    m.install("lib", &target(), &mut |_| {}).await.unwrap();
    let mods = tmp.path().join("mods");
    // Known on Modrinth but not in the registry.
    std::fs::write(mods.join("sodium-manual.jar"), SODIUM).unwrap();
    std::fs::write(mods.join("mystery.jar"), b"???").unwrap();
    std::fs::write(mods.join("notes.txt"), b"ignored").unwrap();
    std::fs::write(mods.join("off.jar.disabled"), b"???2").unwrap();

    let class_of =
        |r: &ScanReport, n: &str| r.mods.iter().find(|m| m.file_name == n).unwrap().class;
    let r = m.scan().await.unwrap();
    // lib.jar and sodium.jar (its cyclic dependency) plus the three extras.
    assert_eq!(r.mods.len(), 5);
    assert_eq!(class_of(&r, "lib.jar"), ModClass::Managed);
    assert_eq!(class_of(&r, "sodium-manual.jar"), ModClass::KnownModrinth);
    assert_eq!(
        r.mods
            .iter()
            .find(|m| m.file_name == "sodium-manual.jar")
            .unwrap()
            .known
            .as_ref()
            .unwrap()
            .project_id,
        "sodium"
    );
    assert_eq!(class_of(&r, "mystery.jar"), ModClass::Unknown);
    let off = r
        .mods
        .iter()
        .find(|m| m.file_name == "off.jar.disabled")
        .unwrap();
    assert!(!off.enabled);

    std::fs::write(mods.join("lib.jar"), b"patched").unwrap();
    let r = m.scan_offline().await.unwrap();
    assert_eq!(class_of(&r, "lib.jar"), ModClass::ManagedModified);
    assert_eq!(class_of(&r, "sodium-manual.jar"), ModClass::Unknown);

    std::fs::remove_file(mods.join("lib.jar")).unwrap();
    let r = m.scan_offline().await.unwrap();
    assert_eq!(r.missing.len(), 1);
}

#[test]
fn set_enabled_renames_and_registry_roundtrips() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = tmp.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("a.jar"), b"a").unwrap();
    set_enabled(tmp.path(), "a.jar", false).unwrap();
    assert!(mods.join("a.jar.disabled").exists());
    set_enabled(tmp.path(), "a.jar", false).unwrap();
    set_enabled(tmp.path(), "a.jar", true).unwrap();
    assert!(mods.join("a.jar").exists());

    assert!(Registry::load(tmp.path()).unwrap().mods.is_empty());
    std::fs::write(registry_path(tmp.path()), "{nope").unwrap();
    assert!(matches!(
        Registry::load(tmp.path()),
        Err(ModrinthError::Registry { .. })
    ));
}

#[tokio::test]
async fn server_mods_cannot_be_changed_by_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let entry = ManagedMod {
        project_id: "sodium".into(),
        version_id: "v-sodium".into(),
        slug: "sodium".into(),
        title: "Sodium".into(),
        version_number: "1.0".into(),
        file_name: "sodium.jar".into(),
        sha512: sha(SODIUM),
        size: 1,
        dependency: false,
        dependencies: vec!["lib".into()],
        server: true,
        in_mods_dir: false,
        icon_url: None,
    };
    let lib = ManagedMod {
        project_id: "lib".into(),
        dependency: true,
        dependencies: vec![],
        ..entry.clone()
    };
    sync_server_mods(tmp.path(), &[entry.clone(), lib]).unwrap();
    let err = |r: Result<Vec<ManagedMod>>| r.unwrap_err();
    assert!(matches!(
        err(m.uninstall("sodium")),
        ModrinthError::ServerManaged(_)
    ));
    assert!(matches!(
        err(m.uninstall("lib")),
        ModrinthError::ServerManaged(_)
    ));
    assert!(matches!(
        err(m.update("sodium", &target(), &mut |_| {}).await),
        ModrinthError::ServerManaged(_)
    ));
    assert!(matches!(
        err(m.install("sodium", &target(), &mut |_| {}).await),
        ModrinthError::ServerManaged(_)
    ));
    // No update checks for them, and they are never "missing" or scanned.
    assert!(m.check_updates(&target()).await.unwrap().is_empty());
    assert!(m.scan_offline().await.unwrap().missing.is_empty());
    assert_eq!(m.list().unwrap().len(), 2);
    // A dependency nobody user-installed is not pruned either.
    let mut reg = Registry::load(tmp.path()).unwrap();
    assert!(reg.prune_orphans().is_empty());

    // Syncing again with fewer mods drops the stale entry, keeps user mods.
    let mut reg = Registry::load(tmp.path()).unwrap();
    reg.upsert(ManagedMod {
        project_id: "mine".into(),
        server: false,
        in_mods_dir: true,
        ..entry.clone()
    });
    reg.save(tmp.path()).unwrap();
    sync_server_mods(tmp.path(), &[entry]).unwrap();
    let ids: Vec<_> = m
        .list()
        .unwrap()
        .into_iter()
        .map(|m| m.project_id)
        .collect();
    assert_eq!(ids, ["sodium", "mine"]);
}

#[test]
fn old_registry_without_icon_loads_and_none_is_not_written() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("modrinth.json"),
        r#"{"version":1,"mods":[{"projectId":"a","versionId":"v","fileName":"a.jar","sha512":"h"}]}"#,
    )
    .unwrap();
    let reg = Registry::load(tmp.path()).unwrap();
    assert_eq!(reg.mods[0].icon_url, None);
    reg.save(tmp.path()).unwrap();
    let text = std::fs::read_to_string(tmp.path().join("modrinth.json")).unwrap();
    assert!(!text.contains("iconUrl"));
}
