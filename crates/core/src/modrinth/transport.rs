//! HTTP layer behind a trait, so tests can run offline.

use std::future::Future;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha512};
use tokio::io::AsyncWriteExt;

use super::{ModrinthError, Result};
use crate::http::{self, HttpError};

/// Result of a streamed download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub size: u64,
    /// Lower-case hex sha512 of the written bytes.
    pub sha512: String,
}

/// What the Modrinth code needs from the network.
pub trait Transport: Send + Sync {
    /// GET returning the body text; non-2xx is an error.
    fn get_text(&self, url: &str) -> impl Future<Output = http::Result<String>> + Send;
    /// POST of a JSON body returning the body text.
    fn post_json(
        &self,
        url: &str,
        body: &Value,
    ) -> impl Future<Output = http::Result<String>> + Send;
    /// Streams `url` into `dest` (overwriting it) and hashes the bytes.
    /// `on_progress(transferred, total)`; total is 0 when unknown.
    fn download(
        &self,
        url: &str,
        dest: &Path,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> impl Future<Output = Result<Downloaded>> + Send;
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // Modrinth asks for a unique, identifying User-Agent.
            .user_agent(http::modrinth_user_agent())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .expect("failed to build the Modrinth HTTP client")
    })
}

const API_TIMEOUT: Duration = Duration::from_secs(30);

/// Real network transport.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReqwestTransport;

impl Transport for ReqwestTransport {
    async fn get_text(&self, url: &str) -> http::Result<String> {
        http::send_text(client().get(url).timeout(API_TIMEOUT), url)
            .await
            .map(|(_, t)| t)
    }

    async fn post_json(&self, url: &str, body: &Value) -> http::Result<String> {
        http::send_text(client().post(url).timeout(API_TIMEOUT).json(body), url)
            .await
            .map(|(_, t)| t)
    }

    async fn download(
        &self,
        url: &str,
        dest: &Path,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Downloaded> {
        let io = |what: &str, e| ModrinthError::io(format!("{what} {}", dest.display()), e);
        let request_err = |e: reqwest::Error| {
            ModrinthError::from(HttpError::Request {
                code: http::RequestCode::of(&e),
                message: e.to_string(),
                url: url.to_owned(),
            })
        };
        let response = client().get(url).send().await.map_err(request_err)?;
        let status = response.status();
        if !status.is_success() {
            return Err(HttpError::Status {
                code: status.as_u16(),
                message: status.canonical_reason().unwrap_or("").to_owned(),
                body: None,
                url: url.to_owned(),
            }
            .into());
        }
        let total = response.content_length().unwrap_or(0);
        let mut file = tokio::fs::File::create(dest)
            .await
            .map_err(|e| io("Failed to create", e))?;
        let mut hasher = Sha512::new();
        let mut size = 0u64;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(request_err)?;
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| io("Failed to write", e))?;
            size += chunk.len() as u64;
            on_progress(size, total);
        }
        file.flush().await.map_err(|e| io("Failed to write", e))?;
        Ok(Downloaded {
            size,
            sha512: hex::encode(hasher.finalize()),
        })
    }
}
