//! Launcher background: chosen from the distribution index, verified by
//! SHA-256 and cached on disk.
//!
//! The index lists `{url, sha256}` entries. One is picked per launcher run,
//! downloaded once into `<launcher dir>/backgrounds/<sha256>.webp` and reused
//! offline. A file is only ever shown after its hash matched.

use std::future::Future;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Largest accepted download.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const DIR_NAME: &str = "backgrounds";
const EXT: &str = "webp";

/// One background of the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundEntry {
    pub url: String,
    /// Lower-case hex, 64 characters.
    pub sha256: String,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates one JSON entry: https URL and a 64-hex hash.
pub fn parse_entry(value: &Value) -> Option<BackgroundEntry> {
    let url = value.get("url")?.as_str()?.trim();
    let sha256 = value.get("sha256")?.as_str()?.trim();
    let https = url::Url::parse(url)
        .ok()
        .is_some_and(|u| u.scheme() == "https" && u.host_str().is_some());
    if !https || !is_sha256(sha256) {
        tracing::warn!("Ignoring a malformed background entry: {value}");
        return None;
    }
    Some(BackgroundEntry {
        url: url.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
    })
}

/// Valid entries of a JSON array; anything else gives an empty list.
pub fn parse_list(value: &Value) -> Vec<BackgroundEntry> {
    match value {
        Value::Array(items) => items.iter().filter_map(parse_entry).collect(),
        Value::Null => Vec::new(),
        other => {
            tracing::warn!("Ignoring malformed backgrounds list: {other}");
            Vec::new()
        }
    }
}

/// The list a server uses: its own when not empty, else the global one.
pub fn effective<'a>(
    global: &'a [BackgroundEntry],
    server: &'a [BackgroundEntry],
) -> &'a [BackgroundEntry] {
    if server.is_empty() { global } else { server }
}

/// All entries of several lists, each hash once, in order of appearance.
pub fn union<'a>(lists: impl IntoIterator<Item = &'a [BackgroundEntry]>) -> Vec<BackgroundEntry> {
    let mut out: Vec<BackgroundEntry> = Vec::new();
    for e in lists.into_iter().flatten() {
        if !out.iter().any(|o| o.sha256 == e.sha256) {
            out.push(e.clone());
        }
    }
    out
}

/// Picks an entry; `seed` is the injected randomness.
pub fn pick(list: &[BackgroundEntry], seed: u64) -> Option<&BackgroundEntry> {
    if list.is_empty() {
        return None;
    }
    list.get((seed % list.len() as u64) as usize)
}

/// Random seed for [`pick`].
pub fn random_seed() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
    }
    u64::from_le_bytes(bytes)
}

/// Cache directory inside the launcher directory.
pub fn cache_dir(launcher_dir: &Path) -> PathBuf {
    launcher_dir.join(DIR_NAME)
}

fn file_for(dir: &Path, sha256: &str) -> PathBuf {
    dir.join(format!("{sha256}.{EXT}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn cached_ok(path: &Path, sha256: &str) -> bool {
    std::fs::read(path).is_ok_and(|b| b.len() <= MAX_BYTES && sha256_hex(&b) == sha256)
}

/// Name of a cache file: 64 hex characters plus `.webp`.
fn cache_hash(path: &Path) -> Option<String> {
    if path.extension()?.to_str()? != EXT {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    is_sha256(stem).then(|| stem.to_owned())
}

/// Removes cached backgrounds that are not in `keep`. Other files stay.
pub fn prune(dir: &Path, keep: &[BackgroundEntry]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let Some(hash) = cache_hash(&path) else {
            continue;
        };
        let listed = keep.iter().any(|k| k.sha256 == hash);
        if listed || !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Err(err) = std::fs::remove_file(&path) {
            tracing::warn!("Cannot remove the old background {}: {err}", path.display());
        }
    }
}

/// Any previously cached background whose content matches its name.
pub fn any_cached(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| cache_hash(p).is_some_and(|h| cached_ok(p, &h)))
        .collect();
    found.sort();
    found.into_iter().next()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// [`ensure`] with an injected transport `fetch(url) -> bytes`.
///
/// Returns the verified cached file, downloading it when needed. On failure
/// any other cached background is used; `None` when there is none.
pub async fn ensure_with<F, Fut>(
    dir: &Path,
    entry: &BackgroundEntry,
    list: &[BackgroundEntry],
    fetch: F,
) -> Option<PathBuf>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    let path = file_for(dir, &entry.sha256);
    if cached_ok(&path, &entry.sha256) {
        prune(dir, list);
        return Some(path);
    }
    let result = match fetch(entry.url.clone()).await {
        Ok(bytes) if bytes.len() > MAX_BYTES => Err("too large".to_owned()),
        Ok(bytes) if sha256_hex(&bytes) != entry.sha256 => Err("hash mismatch".to_owned()),
        Ok(bytes) => std::fs::create_dir_all(dir)
            .and_then(|()| write_atomic(&path, &bytes))
            .map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => {
            prune(dir, list);
            Some(path)
        }
        Err(e) => {
            tracing::warn!("Background {} unavailable: {e}", entry.url);
            any_cached(dir)
        }
    }
}

/// Downloads `url` with the shared client, refusing bodies over [`MAX_BYTES`].
pub async fn fetch_http(url: String) -> Result<Vec<u8>, String> {
    let mut response = crate::http::client()
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("status {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err("too large".to_owned());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err("too large".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Verified local file for `entry` (see [`ensure_with`]).
pub async fn ensure(
    launcher_dir: &Path,
    entry: &BackgroundEntry,
    list: &[BackgroundEntry],
) -> Option<PathBuf> {
    ensure_with(&cache_dir(launcher_dir), entry, list, fetch_http).await
}

/// No entry to show: use whatever is cached.
pub fn offline_fallback(launcher_dir: &Path) -> Option<PathBuf> {
    any_cached(&cache_dir(launcher_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry_for(bytes: &[u8]) -> BackgroundEntry {
        let sha256 = sha256_hex(bytes);
        BackgroundEntry {
            url: format!("https://static.example/{sha256}.webp"),
            sha256,
        }
    }

    #[test]
    fn parses_only_valid_entries() {
        let h = "a".repeat(64);
        let list = parse_list(&json!([
            {"url": format!("https://x/{h}.webp"), "sha256": h.to_uppercase()},
            {"url": "http://x/a.webp", "sha256": h},
            {"url": "https://x/a.webp", "sha256": "abc"},
            {"url": "https://x/a.webp"},
            "junk"
        ]));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].sha256, h);
        assert!(parse_list(&json!({"a": 1})).is_empty());
        assert!(parse_list(&Value::Null).is_empty());
    }

    #[test]
    fn server_list_replaces_the_global_one() {
        let g = vec![entry_for(b"g")];
        let own = vec![entry_for(b"s")];
        assert_eq!(effective(&g, &own), own.as_slice());
        assert_eq!(effective(&g, &[]), g.as_slice());
        assert!(effective(&[], &[]).is_empty());
    }

    #[test]
    fn union_deduplicates() {
        let a = entry_for(b"a");
        let b = entry_for(b"b");
        let one = vec![a.clone(), b.clone()];
        let two = vec![b.clone()];
        let all = union([one.as_slice(), two.as_slice()]);
        assert_eq!(all, vec![a, b]);
    }

    #[test]
    fn pick_is_deterministic_for_a_seed() {
        let list = vec![entry_for(b"a"), entry_for(b"b"), entry_for(b"c")];
        assert_eq!(pick(&list, 4), Some(&list[1]));
        assert_eq!(pick(&list, 3), Some(&list[0]));
        assert_eq!(pick(&[], 1), None);
    }

    #[tokio::test]
    async fn hash_mismatch_is_rejected_and_not_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let e = entry_for(b"expected");
        let got = ensure_with(tmp.path(), &e, std::slice::from_ref(&e), |_| async {
            Ok(b"tampered".to_vec())
        })
        .await;
        assert_eq!(got, None);
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn download_is_saved_and_cache_hit_needs_no_network() {
        let tmp = tempfile::tempdir().unwrap();
        let e = entry_for(b"image");
        let list = std::slice::from_ref(&e);
        let p = ensure_with(tmp.path(), &e, list, |_| async { Ok(b"image".to_vec()) })
            .await
            .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"image");
        let again = ensure_with(tmp.path(), &e, list, |_| async {
            panic!("network used on a cache hit")
        })
        .await;
        assert_eq!(again, Some(p));
    }

    #[tokio::test]
    async fn oversized_download_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let e = entry_for(b"x");
        let got = ensure_with(tmp.path(), &e, std::slice::from_ref(&e), |_| async {
            Ok(vec![0u8; MAX_BYTES + 1])
        })
        .await;
        assert_eq!(got, None);
    }

    #[tokio::test]
    async fn falls_back_to_any_cached_file_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let old = entry_for(b"old");
        std::fs::write(file_for(tmp.path(), &old.sha256), b"old").unwrap();
        let wanted = entry_for(b"new");
        let got = ensure_with(
            tmp.path(),
            &wanted,
            std::slice::from_ref(&wanted),
            |_| async { Err("offline".to_owned()) },
        )
        .await;
        assert_eq!(got, Some(file_for(tmp.path(), &old.sha256)));
        // A corrupt cached file is not a fallback.
        let bad = tempfile::tempdir().unwrap();
        std::fs::write(file_for(bad.path(), &old.sha256), b"changed").unwrap();
        assert_eq!(any_cached(bad.path()), None);
    }

    #[test]
    fn prune_touches_only_unlisted_hash_named_webp() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = entry_for(b"keep");
        let drop = entry_for(b"drop");
        for f in [
            file_for(tmp.path(), &keep.sha256),
            file_for(tmp.path(), &drop.sha256),
            tmp.path().join("notes.webp"),
            tmp.path().join(format!("{}.png", drop.sha256)),
            tmp.path().join("readme.txt"),
        ] {
            std::fs::write(f, b"x").unwrap();
        }
        // A second list (another server) keeps its file as well.
        let other = entry_for(b"other");
        std::fs::write(file_for(tmp.path(), &other.sha256), b"x").unwrap();
        let all = union([std::slice::from_ref(&keep), std::slice::from_ref(&other)]);
        prune(tmp.path(), &all);
        let mut left: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut want = vec![
            format!("{}.webp", keep.sha256),
            format!("{}.webp", other.sha256),
            format!("{}.png", drop.sha256),
            "notes.webp".into(),
            "readme.txt".into(),
        ];
        want.sort();
        assert_eq!(left, want);
    }
}
