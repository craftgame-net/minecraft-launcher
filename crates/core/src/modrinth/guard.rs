//! Launch-time filter of the mods folder (anti x-ray policy).
//!
//! # Policy
//!
//! Before the game starts, every mod file under `<instance>/mods/` gets a
//! verdict:
//!
//! | [`ModClass`]      | Verdict |
//! |-------------------|---------|
//! | `Managed`         | loads |
//! | `KnownModrinth`   | loads (sha512 resolves on Modrinth) |
//! | `ManagedModified` | ignored: the hash no longer matches what the launcher installed |
//! | `Unknown`         | ignored: not ours and not on Modrinth |
//!
//! Ignored files are never deleted or overwritten.
//!
//! # How a file is kept from the game
//!
//! Forge and Fabric scan `<gameDir>/mods` themselves, and no portable launch
//! argument moves that folder (the game directory also holds saves, config
//! and options, so it cannot move either). So ignored files are *moved* to
//! `<instance>/mods-ignored/` (same relative path) before the spawn and moved
//! back by [`restore_ignored`] when the game exits, when the launch fails
//! before the game starts, and at the start of the next guard run (this covers
//! a launcher crash or a game that outlived a cancelled run).
//!
//! Trade-offs against the alternatives:
//! - a folder of links or copies needs a game argument that points the loader
//!   to it; there is none for Forge, so the game would still see the original;
//! - renaming in place (`x.jar.disabled`) collides with the user's own
//!   disabled mods and survives a crash looking like user state;
//! - moving is a same-volume rename (instant, no extra disk) and lives in a
//!   folder no loader reads. The cost: while the game runs the ignored files
//!   are not in `mods/`, and a restore that finds the name taken by a new
//!   file keeps both (`x (1).jar`).
//!
//! Candidates are `*.jar`, `*.zip` and `*.litemod` at any depth of `mods/`
//! (old Forge reads `mods/<mc version>/`). `*.disabled` files are never
//! loaded and are left alone. Unpacked mod directories are not checked.
//!
//! # Offline
//!
//! Positive verdicts (sha512 resolved on Modrinth) are cached in
//! `<instance>/modrinth-verdicts.json`, so an offline start still loads jars
//! that were verified before. A jar that is not cached and cannot be looked
//! up (no network) counts as unknown and is ignored. Negative verdicts are
//! never cached: a jar that Modrinth learns later is picked up on the next
//! online launch.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::api::ModrinthClient;
use super::registry::{Registry, mods_dir};
use super::scan::{KnownMod, LocalJar, ModClass, classify, hash_jar};
use super::transport::Transport;
use super::{ModrinthError, Result};

/// Folder (inside the instance) that holds ignored files during a game run.
pub const IGNORED_DIR: &str = "mods-ignored";
/// Verdict cache file name (inside the instance, outside `mods/`).
pub const VERDICTS_FILE: &str = "modrinth-verdicts.json";

/// `<instance>/mods-ignored`.
pub fn ignored_dir(inst_dir: &Path) -> PathBuf {
    inst_dir.join(IGNORED_DIR)
}

/// `<instance>/modrinth-verdicts.json`.
pub fn verdicts_path(inst_dir: &Path) -> PathBuf {
    inst_dir.join(VERDICTS_FILE)
}

/// Why a file is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreReason {
    /// Not launcher-managed and unknown to Modrinth (or Modrinth was
    /// unreachable and the hash is not cached).
    Unknown,
    /// Launcher-managed, but the file changed after the install.
    Modified,
}

/// A mod file the game will not see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredMod {
    /// Path relative to `mods/`, with `/` separators.
    pub file: String,
    pub sha512: String,
    pub reason: IgnoreReason,
}

/// Result of [`guard_mods`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuardReport {
    /// Files the game will load.
    pub allowed: usize,
    /// Files moved out of `mods/` until the game exits.
    pub ignored: Vec<IgnoredMod>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedMod {
    project_id: String,
    version_id: String,
    version_number: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct VerdictFile {
    version: u32,
    /// sha512 -> Modrinth identity. Positive verdicts only.
    #[serde(default)]
    known: BTreeMap<String, CachedMod>,
}

fn load_verdicts(inst_dir: &Path) -> BTreeMap<String, CachedMod> {
    let path = verdicts_path(inst_dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return BTreeMap::new();
    };
    match serde_json::from_str::<VerdictFile>(&text) {
        Ok(f) => f.known,
        Err(e) => {
            // A broken cache only costs a lookup; never fail the launch on it.
            tracing::warn!("Ignoring invalid {}: {e}", path.display());
            BTreeMap::new()
        }
    }
}

fn save_verdicts(inst_dir: &Path, known: BTreeMap<String, CachedMod>) -> Result<()> {
    let path = verdicts_path(inst_dir);
    let text = serde_json::to_string_pretty(&VerdictFile { version: 1, known })
        .expect("serialising JSON to memory");
    let tmp = path.with_extension("json.tmp");
    std::fs::create_dir_all(inst_dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| ModrinthError::io(format!("Failed to write {}", path.display()), e))
}

fn is_candidate(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".jar", ".zip", ".litemod"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Relative paths of all regular files under `root` (not following directory
/// links), sorted. A missing root is an empty list.
fn walk(root: &Path, keep: &dyn Fn(&str) -> bool) -> std::io::Result<Vec<String>> {
    fn go(
        root: &Path,
        rel: &str,
        depth: usize,
        keep: &dyn Fn(&str) -> bool,
        out: &mut Vec<String>,
    ) -> std::io::Result<()> {
        let dir = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && rel.is_empty() => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if depth < 8 {
                    go(root, &child, depth + 1, keep, out)?;
                }
            } else if keep(&name) && entry.path().is_file() {
                out.push(child);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    go(root, "", 0, keep, &mut out)?;
    out.sort();
    Ok(out)
}

fn io_err(context: String) -> impl FnOnce(std::io::Error) -> ModrinthError {
    move |e| ModrinthError::io(context, e)
}

/// `dest`, or `stem (n).ext` next to it when taken.
fn free_name(dest: PathBuf) -> PathBuf {
    if !dest.exists() && dest.symlink_metadata().is_err() {
        return dest;
    }
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| dest.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists() && p.symlink_metadata().is_err())
        .expect("an unused name exists")
}

fn move_file(from: &Path, to: PathBuf) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .map_err(io_err(format!("Failed to create {}", parent.display())))?;
    }
    std::fs::rename(from, &to).map_err(io_err(format!(
        "Failed to move {} to {}",
        from.display(),
        to.display()
    )))
}

/// Moves everything in `<instance>/mods-ignored/` back to `mods/`. A name
/// that is taken meanwhile is not overwritten (the file gets ` (n)`). Returns
/// the number of restored files. Blocking. Tries every file, then reports the
/// first error.
pub fn restore_ignored(inst_dir: &Path) -> Result<usize> {
    let src = ignored_dir(inst_dir);
    let dst = mods_dir(inst_dir);
    let files =
        walk(&src, &|_| true).map_err(io_err(format!("Failed to read {}", src.display())))?;
    let (mut restored, mut first_err) = (0, None);
    for rel in &files {
        match move_file(&src.join(rel), free_name(dst.join(rel))) {
            Ok(()) => restored += 1,
            Err(e) => {
                tracing::error!("Failed to restore ignored mod {rel}: {e}");
                first_err.get_or_insert(e);
            }
        }
    }
    prune_empty_dirs(&src);
    match first_err {
        Some(e) => Err(e),
        None => Ok(restored),
    }
}

/// Removes empty sub-folders and then `dir` itself when empty.
fn prune_empty_dirs(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                prune_empty_dirs(&entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn list_local(inst_dir: &Path) -> Result<Vec<LocalJar>> {
    let dir = mods_dir(inst_dir);
    let files =
        walk(&dir, &is_candidate).map_err(io_err(format!("Failed to read {}", dir.display())))?;
    files
        .into_iter()
        .map(|rel| {
            let path = dir.join(&rel);
            let sha512 =
                hash_jar(&path).map_err(io_err(format!("Failed to hash {}", path.display())))?;
            Ok(LocalJar {
                file_name: rel,
                path,
                enabled: true,
                sha512,
            })
        })
        .collect()
}

/// Applies the policy: restores leftovers of an earlier run, classifies the
/// mods folder (cache first, then Modrinth for the rest; a network failure
/// counts as "unknown"), updates the verdict cache and moves ignored files to
/// `mods-ignored/`. Call [`restore_ignored`] after the game ends.
///
/// Fails closed: an I/O error means files may have stayed visible to the
/// game, so the caller must not start it.
pub async fn guard_mods<T: Transport>(
    client: &ModrinthClient<T>,
    inst_dir: &Path,
) -> Result<GuardReport> {
    let dir = inst_dir.to_path_buf();
    let (jars, reg, mut cache) = tokio::task::spawn_blocking(move || {
        restore_ignored(&dir)?;
        let jars = list_local(&dir)?;
        Ok::<_, ModrinthError>((jars, Registry::load(&dir)?, load_verdicts(&dir)))
    })
    .await
    .map_err(|e| ModrinthError::io("guard task", std::io::Error::other(e)))??;

    let mut report = classify(jars, &reg, &HashMap::new());

    let to_ask: Vec<String> = report
        .mods
        .iter()
        .filter(|m| m.class == ModClass::Unknown && !cache.contains_key(&m.sha512))
        .map(|m| m.sha512.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut cache_changed = false;
    if !to_ask.is_empty() {
        match client.versions_by_hashes(&to_ask).await {
            Ok(found) => {
                for (hash, v) in found {
                    if to_ask.contains(&hash) {
                        cache.insert(
                            hash,
                            CachedMod {
                                project_id: v.project_id,
                                version_id: v.id,
                                version_number: v.version_number,
                            },
                        );
                        cache_changed = true;
                    }
                }
            }
            Err(e) => tracing::warn!("Modrinth lookup failed, unverified mods are ignored: {e}"),
        }
    }

    let present: HashSet<&str> = report.mods.iter().map(|m| m.sha512.as_str()).collect();
    let before = cache.len();
    cache.retain(|hash, _| present.contains(hash.as_str()));
    cache_changed |= cache.len() != before;

    let mut ignored = Vec::new();
    let mut allowed = 0;
    for m in &mut report.mods {
        if m.class == ModClass::Unknown
            && let Some(c) = cache.get(&m.sha512)
        {
            m.class = ModClass::KnownModrinth;
            m.known = Some(KnownMod {
                project_id: c.project_id.clone(),
                version_id: c.version_id.clone(),
                version_number: c.version_number.clone(),
            });
        }
        let reason = match m.class {
            ModClass::Managed | ModClass::KnownModrinth => {
                allowed += 1;
                continue;
            }
            ModClass::ManagedModified => IgnoreReason::Modified,
            ModClass::Unknown => IgnoreReason::Unknown,
        };
        ignored.push(IgnoredMod {
            file: m.file_name.clone(),
            sha512: m.sha512.clone(),
            reason,
        });
    }

    let dir = inst_dir.to_path_buf();
    let to_move = ignored.clone();
    tokio::task::spawn_blocking(move || {
        if cache_changed && let Err(e) = save_verdicts(&dir, cache) {
            // Not fatal: the cache only saves lookups.
            tracing::warn!("{e}");
        }
        let (src, dst) = (mods_dir(&dir), ignored_dir(&dir));
        for m in &to_move {
            move_file(&src.join(&m.file), free_name(dst.join(&m.file)))?;
        }
        Ok::<_, ModrinthError>(())
    })
    .await
    .map_err(|e| ModrinthError::io("guard task", std::io::Error::other(e)))??;

    for m in &ignored {
        tracing::warn!("Ignoring mod {} ({:?})", m.file, m.reason);
    }
    Ok(GuardReport { allowed, ignored })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{Value, json};
    use sha2::{Digest, Sha512};

    use super::*;
    use crate::modrinth::{Downloaded, ManagedMod};

    struct Net {
        /// Bytes known to Modrinth.
        known: Vec<&'static [u8]>,
        online: bool,
        calls: AtomicUsize,
    }

    fn sha(b: &[u8]) -> String {
        hex::encode(Sha512::digest(b))
    }

    impl Transport for Net {
        async fn get_text(&self, url: &str) -> crate::http::Result<String> {
            Err(crate::http::HttpError::Status {
                code: 404,
                message: "no".into(),
                body: None,
                url: url.into(),
            })
        }
        async fn post_json(&self, url: &str, body: &Value) -> crate::http::Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.online {
                return Err(crate::http::HttpError::Status {
                    code: 503,
                    message: "offline".into(),
                    body: None,
                    url: url.into(),
                });
            }
            let mut out = serde_json::Map::new();
            for h in body["hashes"].as_array().unwrap() {
                if self.known.iter().any(|b| h == &sha(b)) {
                    out.insert(
                        h.as_str().unwrap().into(),
                        json!({"id": "v1", "project_id": "p1", "version_number": "1.0"}),
                    );
                }
            }
            Ok(Value::Object(out).to_string())
        }
        async fn download(
            &self,
            _: &str,
            _: &Path,
            _: &mut (dyn FnMut(u64, u64) + Send),
        ) -> crate::modrinth::Result<Downloaded> {
            unreachable!()
        }
    }

    fn net(known: Vec<&'static [u8]>, online: bool) -> ModrinthClient<Net> {
        ModrinthClient::new(Net {
            known,
            online,
            calls: AtomicUsize::new(0),
        })
    }

    fn put(inst: &Path, rel: &str, bytes: &[u8]) {
        let p = mods_dir(inst).join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        walk(dir, &|_| true).unwrap()
    }

    fn register(inst: &Path, file: &str, bytes: &[u8]) {
        let mut reg = Registry::load(inst).unwrap();
        reg.upsert(ManagedMod {
            project_id: file.into(),
            version_id: "v".into(),
            slug: String::new(),
            title: String::new(),
            version_number: String::new(),
            file_name: file.into(),
            sha512: sha(bytes),
            size: bytes.len() as u64,
            dependency: false,
            dependencies: vec![],
            server: false,
            in_mods_dir: true,
            icon_url: None,
        });
        reg.save(inst).unwrap();
    }

    #[tokio::test]
    async fn server_mods_in_the_mods_folder_are_managed_even_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path();
        put(inst, "required.jar", b"required");
        let origin = crate::modrinth::ModrinthOrigin {
            project_id: "req".into(),
            version_id: "v".into(),
            slug: "req".into(),
            title: "Req".into(),
            version_number: "1".into(),
            file_name: "required.jar".into(),
            sha512: sha(b"required"),
            size: 8,
            dependency: false,
            requires: vec![],
            icon_url: None,
            dir: None,
        };
        crate::modrinth::sync_server_mods(inst, &[origin.to_managed(true)]).unwrap();
        put(inst, "foreign.jar", b"foreign");
        let r = guard_mods(&net(vec![], false), inst).await.unwrap();
        assert_eq!(r.allowed, 1);
        assert_eq!(r.ignored.len(), 1);
        assert_eq!(r.ignored[0].file, "foreign.jar");
        assert!(mods_dir(inst).join("required.jar").exists());
    }

    #[tokio::test]
    async fn policy_per_class_and_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path();
        put(inst, "managed.jar", b"managed");
        register(inst, "managed.jar", b"managed");
        put(inst, "modified.jar", b"changed");
        register(inst, "modified.jar", b"original");
        put(inst, "known.jar", b"known");
        put(inst, "foreign.jar", b"foreign");
        put(inst, "1.20.1/nested.jar", b"nested-foreign");
        put(inst, "off.jar.disabled", b"off");
        put(inst, "readme.txt", b"txt");

        let c = net(vec![b"known"], true);
        let r = guard_mods(&c, inst).await.unwrap();
        assert_eq!(r.allowed, 2);
        let mut got: Vec<_> = r
            .ignored
            .iter()
            .map(|m| (m.file.as_str(), m.reason))
            .collect();
        got.sort_by_key(|(f, _)| *f);
        assert_eq!(
            got,
            [
                ("1.20.1/nested.jar", IgnoreReason::Unknown),
                ("foreign.jar", IgnoreReason::Unknown),
                ("modified.jar", IgnoreReason::Modified),
            ]
        );
        assert_eq!(
            names(&mods_dir(inst)),
            ["known.jar", "managed.jar", "off.jar.disabled", "readme.txt"]
        );
        assert_eq!(
            names(&ignored_dir(inst)),
            ["1.20.1/nested.jar", "foreign.jar", "modified.jar"]
        );
        // Contents are untouched.
        assert_eq!(
            std::fs::read(ignored_dir(inst).join("foreign.jar")).unwrap(),
            b"foreign"
        );

        assert_eq!(restore_ignored(inst).unwrap(), 3);
        assert!(!ignored_dir(inst).exists());
        assert_eq!(names(&mods_dir(inst)).len(), 7);
    }

    #[tokio::test]
    async fn offline_uses_cache_and_ignores_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path();
        put(inst, "known.jar", b"known");
        put(inst, "foreign.jar", b"foreign");

        let online = net(vec![b"known"], true);
        let r = guard_mods(&online, inst).await.unwrap();
        assert_eq!(r.ignored.len(), 1);
        restore_ignored(inst).unwrap();
        let cached = std::fs::read_to_string(verdicts_path(inst)).unwrap();
        assert!(cached.contains(&sha(b"known")));
        assert!(!cached.contains(&sha(b"foreign")));

        // Offline: the cached jar loads without any request for it; a new
        // unverifiable jar is ignored.
        put(inst, "new.jar", b"new");
        let offline = net(vec![], false);
        let r = guard_mods(&offline, inst).await.unwrap();
        let mut ignored: Vec<_> = r.ignored.iter().map(|m| m.file.clone()).collect();
        ignored.sort();
        assert_eq!(ignored, ["foreign.jar", "new.jar"]);
        assert_eq!(r.allowed, 1);
        assert!(names(&mods_dir(inst)) == ["known.jar"]);
    }

    #[tokio::test]
    async fn cached_jars_cause_no_request_and_cache_is_pruned() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path();
        put(inst, "known.jar", b"known");
        let c = net(vec![b"known"], true);
        guard_mods(&c, inst).await.unwrap();
        assert_eq!(c.transport().calls.load(Ordering::SeqCst), 1);
        guard_mods(&c, inst).await.unwrap();
        assert_eq!(c.transport().calls.load(Ordering::SeqCst), 1);

        std::fs::remove_file(mods_dir(inst).join("known.jar")).unwrap();
        guard_mods(&c, inst).await.unwrap();
        assert!(
            !std::fs::read_to_string(verdicts_path(inst))
                .unwrap()
                .contains(&sha(b"known"))
        );
    }

    #[tokio::test]
    async fn leftovers_are_restored_and_names_are_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = tmp.path();
        let c = net(vec![], true);
        put(inst, "a.jar", b"a1");
        guard_mods(&c, inst).await.unwrap();
        // Crash: nothing restored, the user drops another a.jar.
        put(inst, "a.jar", b"a2");
        let r = guard_mods(&c, inst).await.unwrap();
        // Both unknown; the first was restored as "a (1).jar" and re-ignored.
        assert_eq!(r.ignored.len(), 2);
        assert!(names(&mods_dir(inst)).is_empty());
        assert_eq!(names(&ignored_dir(inst)), ["a (1).jar", "a.jar"]);
        let mut contents: Vec<_> = names(&ignored_dir(inst))
            .iter()
            .map(|n| std::fs::read(ignored_dir(inst).join(n)).unwrap())
            .collect();
        contents.sort();
        assert_eq!(contents, [b"a1".to_vec(), b"a2".to_vec()]);
    }

    #[tokio::test]
    async fn missing_mods_dir_is_fine() {
        let tmp = tempfile::tempdir().unwrap();
        let r = guard_mods(&net(vec![], true), tmp.path()).await.unwrap();
        assert_eq!(r, GuardReport::default());
    }
}
