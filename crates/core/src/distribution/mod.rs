//! Distribution index: fetch, disk cache and parsed model.

pub mod maven;
mod model;
pub mod platform;

pub use model::*;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::endpoints;
use crate::modrinth::{
    ModrinthClient, ModrinthError, RESOLUTIONS_FILE, ReqwestTransport, Transport, resolve_index,
};

/// File name of the cached index inside the launcher directory.
pub const DISTRIBUTION_FILE: &str = "distribution.json";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DistributionError {
    #[error("FATAL: Unable to load distribution from remote server or local disk.")]
    Unavailable,
    #[error("FATAL: Unable to load distribution from local disk.")]
    LocalUnavailable,
    /// The index loaded but is not a valid distribution.
    #[error(transparent)]
    Invalid(#[from] ModelError),
    /// A Modrinth source of the index could not be resolved (unknown
    /// version, invalid source).
    #[error("{prefix}: {0}", prefix = MODRINTH_ERROR)]
    Modrinth(String),
    /// Modrinth serves a file that differs from the hash the index pins.
    #[error("{prefix}: {0}", prefix = MODRINTH_PIN_ERROR)]
    ModrinthPin(String),
    /// No network and no cached resolution.
    #[error("{prefix}: {0}", prefix = MODRINTH_OFFLINE_ERROR)]
    ModrinthOffline(String),
}

/// Start of the text of [`DistributionError::Modrinth`]. The launch
/// orchestrator tells the kinds apart by these prefixes.
pub const MODRINTH_ERROR: &str = "Unable to resolve the Modrinth mods of the distribution";
/// Start of the text of [`DistributionError::ModrinthPin`].
pub const MODRINTH_PIN_ERROR: &str = "A Modrinth mod does not match the pin of the distribution";
/// Start of the text of [`DistributionError::ModrinthOffline`].
pub const MODRINTH_OFFLINE_ERROR: &str =
    "Unable to reach Modrinth for the mods of the distribution";

/// Loads and caches the distribution index (`DistributionAPI`).
///
/// One instance per process. Directories are fixed at creation: a data
/// directory change applies after a restart.
pub struct DistributionApi<T = ReqwestTransport> {
    modrinth: ModrinthClient<T>,
    launcher_dir: PathBuf,
    common_dir: PathBuf,
    instance_dir: PathBuf,
    remote_url: Option<String>,
    current: Mutex<Option<Arc<Distribution>>>,
}

impl DistributionApi {
    /// Uses [`endpoints::SERVER_LIST`] as the remote index.
    pub fn new(launcher_dir: PathBuf, common_dir: PathBuf, instance_dir: PathBuf) -> Self {
        Self::with_remote(
            launcher_dir,
            common_dir,
            instance_dir,
            Some(endpoints::SERVER_LIST.to_owned()),
        )
    }

    /// `remote_url = None` disables the network (local only).
    pub fn with_remote(
        launcher_dir: PathBuf,
        common_dir: PathBuf,
        instance_dir: PathBuf,
        remote_url: Option<String>,
    ) -> Self {
        Self::with_modrinth(
            launcher_dir,
            common_dir,
            instance_dir,
            remote_url,
            ModrinthClient::default(),
        )
    }
}

impl<T: Transport> DistributionApi<T> {
    /// Like [`DistributionApi::with_remote`] with a given Modrinth client
    /// (tests use a fake transport).
    pub fn with_modrinth(
        launcher_dir: PathBuf,
        common_dir: PathBuf,
        instance_dir: PathBuf,
        remote_url: Option<String>,
        modrinth: ModrinthClient<T>,
    ) -> Self {
        Self {
            modrinth,
            launcher_dir,
            common_dir,
            instance_dir,
            remote_url,
            current: Mutex::new(None),
        }
    }

    pub fn distribution_path(&self) -> PathBuf {
        self.launcher_dir.join(DISTRIBUTION_FILE)
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    pub fn instance_dir(&self) -> &Path {
        &self.instance_dir
    }

    /// `<launcherDir>/modrinth-resolutions.json`.
    pub fn resolutions_path(&self) -> PathBuf {
        self.launcher_dir.join(RESOLUTIONS_FILE)
    }

    /// Memoized: the first call loads remote, then local; later calls do
    /// no network request.
    ///
    /// The memo is set only after a successful parse, so a failure is
    /// retried on the next call.
    pub async fn get_distribution(&self) -> Result<Arc<Distribution>, DistributionError> {
        let mut current = self.current.lock().await;
        if let Some(d) = current.as_ref() {
            return Ok(d.clone());
        }
        let d = Arc::new(self.load().await?.ok_or(DistributionError::Unavailable)?);
        *current = Some(d.clone());
        Ok(d)
    }

    /// Memoized like [`Self::get_distribution`] but reads only the disk cache.
    pub async fn get_distribution_local_load_only(
        &self,
    ) -> Result<Arc<Distribution>, DistributionError> {
        let mut current = self.current.lock().await;
        if let Some(d) = current.as_ref() {
            return Ok(d.clone());
        }
        let d = Arc::new(
            self.pull_local()
                .await?
                .ok_or(DistributionError::LocalUnavailable)?,
        );
        *current = Some(d.clone());
        Ok(d)
    }

    /// Loads again (remote, then local). When both fail, logs a warning and
    /// returns the in-memory copy, which may be `None`.
    pub async fn refresh_distribution_or_fallback(
        &self,
    ) -> Result<Option<Arc<Distribution>>, DistributionError> {
        let loaded = self.load().await?;
        let mut current = self.current.lock().await;
        match loaded {
            Some(d) => {
                let d = Arc::new(d);
                *current = Some(d.clone());
                Ok(Some(d))
            }
            None => {
                tracing::warn!(
                    "Failed to refresh distribution, falling back to current load (if exists)."
                );
                Ok(current.clone())
            }
        }
    }

    /// The in-memory copy, if loaded.
    pub async fn current(&self) -> Option<Arc<Distribution>> {
        self.current.lock().await.clone()
    }

    /// `_loadDistributionNullable`: remote, else local.
    ///
    /// The remote response is parsed before it replaces the cache.
    /// A response that is JSON but not a valid index is discarded and the
    /// local copy is used, so a bad response cannot destroy the cache.
    async fn load(&self) -> Result<Option<Distribution>, DistributionError> {
        if let Some(value) = self.pull_remote().await {
            match self.parse(value.clone()).await {
                Ok(d) => {
                    if let Err(e) = self.write_cache(&value).await {
                        tracing::warn!(
                            "Failed to write {}: {e}",
                            self.distribution_path().display()
                        );
                    }
                    return Ok(Some(d));
                }
                Err(e) => {
                    tracing::error!("Remote distribution is invalid, using the local copy: {e}")
                }
            }
        }
        self.pull_local().await
    }

    /// Resolves the Modrinth sources (cache first, see
    /// [`crate::modrinth::source`]), then parses. `raw` of the result is the
    /// index as received, without the resolved modules.
    async fn parse(&self, value: Value) -> Result<Distribution, DistributionError> {
        let resolved = resolve_index(&self.modrinth, &self.resolutions_path(), value.clone())
            .await
            .map_err(|e| {
                let text = e.to_string();
                match e {
                    ModrinthError::Http(_) => DistributionError::ModrinthOffline(text),
                    ModrinthError::PinMismatch { .. } => DistributionError::ModrinthPin(text),
                    _ => DistributionError::Modrinth(text),
                }
            })?;
        let mut d = Distribution::from_value(resolved, &self.common_dir, &self.instance_dir)?;
        d.raw = value;
        Ok(d)
    }

    async fn pull_remote(&self) -> Option<Value> {
        let url = self.remote_url.as_deref()?;
        let text = match crate::http::get_text(url).await {
            Ok(text) => text,
            Err(e) => {
                tracing::error!("Error during distribution request: {e}");
                return None;
            }
        };
        if text.is_empty() {
            return None;
        }
        match serde_json::from_str(&text) {
            Ok(Value::Null) => None,
            Ok(value) => Some(value),
            Err(_) => {
                tracing::error!("Distribution request received unexepected body (Parse Error).");
                None
            }
        }
    }

    /// Reads the cache. Missing or malformed JSON gives `None`; JSON that is
    /// not a valid index is an error.
    async fn pull_local(&self) -> Result<Option<Distribution>, DistributionError> {
        let path = self.distribution_path();
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(_) => {
                tracing::error!("No distribution file found at {}!", path.display());
                return Ok(None);
            }
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Null) => Ok(None),
            Ok(value) => Ok(Some(self.parse(value).await?)),
            Err(_) => {
                tracing::error!("Malformed distribution file at {}", path.display());
                Ok(None)
            }
        }
    }

    /// Compact JSON plus `\n`, like `fs-extra.writeJson`, via a temp file.
    async fn write_cache(&self, value: &Value) -> std::io::Result<()> {
        let path = self.distribution_path();
        tokio::fs::create_dir_all(&self.launcher_dir).await?;
        let mut text = serde_json::to_string(value).map_err(std::io::Error::other)?;
        text.push('\n');
        let tmp = path.with_extension("json.tmp");
        tokio::fs::write(&tmp, text).await?;
        tokio::fs::rename(&tmp, &path).await
    }
}

#[cfg(test)]
pub(crate) mod test_server {
    //! Minimal HTTP/1.1 server for offline tests.

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// What the server does for one request.
    #[derive(Clone)]
    pub enum Reply {
        /// Status and body with a correct Content-Length.
        Ok(u16, Vec<u8>),
        /// Sends headers announcing `len` bytes, writes `partial`, then closes.
        Truncated { len: usize, partial: Vec<u8> },
        /// Closes the connection without answering.
        Drop,
    }

    pub struct TestServer {
        pub base: String,
        pub hits: Arc<AtomicUsize>,
    }

    impl TestServer {
        pub fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    /// Starts a server; `route(path, hit_number)` picks the reply.
    pub async fn serve<F>(route: F) -> TestServer
    where
        F: Fn(&str, usize) -> Reply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let route = Arc::new(route);
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let route = route.clone();
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    let (status, len, body) = match route(&path, n) {
                        Reply::Drop => return,
                        Reply::Ok(status, body) => (status, body.len(), body),
                        Reply::Truncated { len, partial } => (200, len, partial),
                    };
                    let head = format!(
                        "HTTP/1.1 {status} Status\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        TestServer { base, hits }
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{Reply, serve};
    use super::*;
    use serde_json::json;

    fn index(id: &str) -> Value {
        json!({"version": "1", "servers": [{"id": id, "address": "h", "minecraftVersion": "1.20.1", "modules": []}]})
    }

    fn api(dir: &Path, url: Option<String>) -> DistributionApi {
        DistributionApi::with_remote(
            dir.to_path_buf(),
            dir.join("common"),
            dir.join("instances"),
            url,
        )
    }

    #[test]
    fn backgrounds_are_parsed_and_server_lists_take_precedence() {
        let h = |c: &str| c.repeat(64);
        let e = |c: &str| json!({"url": format!("https://x/{}.webp", h(c)), "sha256": h(c)});
        let raw = json!({"version": "1", "backgrounds": [e("a"), {"url": "http://x/a.webp", "sha256": h("a")}],
        "servers": [
            {"id": "own", "address": "h", "minecraftVersion": "1.20.1", "modules": [], "backgrounds": [e("b")]},
            {"id": "plain", "address": "h", "minecraftVersion": "1.20.1", "modules": []},
            {"id": "bad", "address": "h", "minecraftVersion": "1.20.1", "modules": [],
             "backgrounds": [{"url": "https://x/o.webp", "sha256": "zz"}]}
        ]});
        let d = Distribution::from_value(raw, Path::new("c"), Path::new("i")).unwrap();
        assert_eq!(d.backgrounds.len(), 1);
        assert_eq!(d.backgrounds_for("own")[0].sha256, h("b"));
        assert_eq!(d.backgrounds_for("plain")[0].sha256, h("a"));
        // An empty (invalid) own list falls back to the global one.
        assert_eq!(d.backgrounds_for("bad")[0].sha256, h("a"));
        assert_eq!(d.backgrounds_for("missing")[0].sha256, h("a"));
        let all: Vec<_> = d.all_backgrounds().into_iter().map(|e| e.sha256).collect();
        assert_eq!(all, vec![h("a"), h("b")]);
    }

    #[tokio::test]
    async fn remote_ok_writes_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let body = serde_json::to_vec(&index("remote")).unwrap();
        let srv = serve(move |_, _| Reply::Ok(200, body.clone())).await;
        let api = api(tmp.path(), Some(srv.base.clone()));
        let d = api.get_distribution().await.unwrap();
        assert_eq!(d.servers[0].id, "remote");
        let cached = std::fs::read_to_string(tmp.path().join(DISTRIBUTION_FILE)).unwrap();
        assert!(cached.ends_with("}\n"));
        assert_eq!(
            serde_json::from_str::<Value>(&cached).unwrap(),
            index("remote")
        );
        // Memoized: no second request.
        api.get_distribution().await.unwrap();
        assert_eq!(srv.hits(), 1);
    }

    #[tokio::test]
    async fn remote_failure_falls_back_to_local() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(DISTRIBUTION_FILE),
            index("local").to_string(),
        )
        .unwrap();
        let srv = serve(|_, _| Reply::Ok(500, b"oops".to_vec())).await;
        let d = api(tmp.path(), Some(srv.base.clone()))
            .get_distribution()
            .await
            .unwrap();
        assert_eq!(d.servers[0].id, "local");
    }

    #[tokio::test]
    async fn invalid_remote_index_keeps_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join(DISTRIBUTION_FILE);
        std::fs::write(&cache, index("local").to_string()).unwrap();
        let srv = serve(|_, _| Reply::Ok(200, b"[]".to_vec())).await;
        let d = api(tmp.path(), Some(srv.base.clone()))
            .get_distribution()
            .await
            .unwrap();
        assert_eq!(d.servers[0].id, "local");
        assert_eq!(
            std::fs::read_to_string(&cache).unwrap(),
            index("local").to_string()
        );
    }

    #[tokio::test]
    async fn both_failing_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let srv = serve(|_, _| Reply::Drop).await;
        let api = api(tmp.path(), Some(srv.base.clone()));
        assert_eq!(
            api.get_distribution().await.unwrap_err(),
            DistributionError::Unavailable
        );
        assert_eq!(
            api.get_distribution().await.unwrap_err().to_string(),
            "FATAL: Unable to load distribution from remote server or local disk."
        );
        // Malformed local file counts as missing.
        std::fs::write(tmp.path().join(DISTRIBUTION_FILE), "\u{feff}{}").unwrap();
        assert_eq!(
            api.get_distribution_local_load_only().await.unwrap_err(),
            DistributionError::LocalUnavailable
        );
        // The failed loads were not memoized.
        std::fs::write(
            tmp.path().join(DISTRIBUTION_FILE),
            index("late").to_string(),
        )
        .unwrap();
        assert_eq!(api.get_distribution().await.unwrap().servers[0].id, "late");
    }

    #[tokio::test]
    async fn refresh_keeps_the_old_copy_when_everything_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join(DISTRIBUTION_FILE);
        let body = serde_json::to_vec(&index("first")).unwrap();
        let srv = serve(move |_, n| {
            if n == 0 {
                Reply::Ok(200, body.clone())
            } else {
                Reply::Drop
            }
        })
        .await;
        let api = api(tmp.path(), Some(srv.base.clone()));
        assert_eq!(api.get_distribution().await.unwrap().servers[0].id, "first");

        // Remote fails: the refresh reparses the cache.
        std::fs::write(&cache, index("cached").to_string()).unwrap();
        let d = api
            .refresh_distribution_or_fallback()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d.servers[0].id, "cached");

        // Remote and local fail: the in-memory copy stays.
        std::fs::remove_file(&cache).unwrap();
        let d = api
            .refresh_distribution_or_fallback()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d.servers[0].id, "cached");
    }

    #[tokio::test]
    async fn invalid_local_index_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(DISTRIBUTION_FILE), "{}").unwrap();
        let err = api(tmp.path(), None).get_distribution().await.unwrap_err();
        assert!(matches!(err, DistributionError::Invalid(_)));
    }

    mod with_modrinth {
        use super::*;
        use crate::modrinth::fake::{FakeTransport, project_json, sha512, version_json};

        const JAR: &[u8] = b"jar";

        fn net() -> FakeTransport {
            let net = FakeTransport::default();
            net.route(
                "/project/sodium/version/v1",
                version_json("v1", "P1", "0.6.0", "sodium.jar", JAR, json!([])),
            );
            net.route("/project/P1", project_json("P1", "sodium", "Sodium"));
            net
        }

        fn mod_index() -> Value {
            json!({"version": "1", "servers": [{"id": "s", "address": "h", "minecraftVersion": "1.21",
                "modules": [{"id": "sodium", "type": "FabricMod",
                             "modrinth": {"project": "sodium", "version": "v1"}}]}]})
        }

        fn api<'a>(
            dir: &Path,
            url: Option<String>,
            net: &'a FakeTransport,
        ) -> DistributionApi<&'a FakeTransport> {
            DistributionApi::with_modrinth(
                dir.to_path_buf(),
                dir.join("common"),
                dir.join("instances"),
                url,
                ModrinthClient::new(net),
            )
        }

        #[tokio::test]
        async fn remote_index_is_resolved_and_the_cache_keeps_the_source_form() {
            let tmp = tempfile::tempdir().unwrap();
            let body = serde_json::to_vec(&mod_index()).unwrap();
            let srv = serve(move |_, _| Reply::Ok(200, body.clone())).await;
            let net = net();
            let d = api(tmp.path(), Some(srv.base.clone()), &net)
                .get_distribution()
                .await
                .unwrap();
            let m = &d.servers[0].modules[0];
            assert_eq!(m.id, "maven.modrinth:sodium:0.6.0");
            assert_eq!(m.artifact.sha512.as_deref(), Some(sha512(JAR).as_str()));
            assert_eq!(d.raw, mod_index());
            // distribution.json holds the index as received.
            let cached = std::fs::read_to_string(tmp.path().join(DISTRIBUTION_FILE)).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&cached).unwrap(), mod_index());
        }

        #[tokio::test]
        async fn offline_start_uses_the_local_index_and_cached_resolutions() {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join(DISTRIBUTION_FILE), mod_index().to_string()).unwrap();
            // Online once, from the local file.
            let net = net();
            api(tmp.path(), None, &net)
                .get_distribution()
                .await
                .unwrap();
            assert!(net.requests() > 0);

            let offline = FakeTransport::default();
            let d = api(tmp.path(), None, &offline)
                .get_distribution()
                .await
                .unwrap();
            assert_eq!(d.servers[0].modules[0].id, "maven.modrinth:sodium:0.6.0");
            assert_eq!(offline.requests(), 0);

            // Never resolved and no network: an error, not a silent skip.
            std::fs::remove_file(tmp.path().join(RESOLUTIONS_FILE)).unwrap();
            let err = api(tmp.path(), None, &offline)
                .get_distribution()
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    DistributionError::Modrinth(_) | DistributionError::ModrinthOffline(_)
                ),
                "{err}"
            );
        }

        #[tokio::test]
        async fn pin_mismatch_is_a_hard_error() {
            let tmp = tempfile::tempdir().unwrap();
            let mut index = mod_index();
            index["servers"][0]["modules"][0]["modrinth"]["sha512"] = json!("00".repeat(64));
            std::fs::write(tmp.path().join(DISTRIBUTION_FILE), index.to_string()).unwrap();
            let net = net();
            let err = api(tmp.path(), None, &net)
                .get_distribution()
                .await
                .unwrap_err();
            assert!(matches!(err, DistributionError::ModrinthPin(_)), "{err}");
            assert!(err.to_string().starts_with(MODRINTH_PIN_ERROR), "{err}");
            assert!(err.to_string().contains("pins"), "{err}");
        }
    }
}
