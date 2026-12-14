//! Offline transport for tests: canned GET bodies by exact URL.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use sha2::{Digest, Sha512};

use super::{API_BASE, Downloaded, ModrinthError, Result, Transport};
use crate::http::HttpError;

pub(crate) fn sha512(bytes: &[u8]) -> String {
    hex::encode(Sha512::digest(bytes))
}

/// Answers GETs from a table; everything else is a 404.
#[derive(Default)]
pub(crate) struct FakeTransport {
    pub gets: Mutex<HashMap<String, String>>,
    pub requests: AtomicUsize,
}

impl FakeTransport {
    pub fn route(&self, path: &str, body: Value) {
        self.gets
            .lock()
            .unwrap()
            .insert(format!("{API_BASE}{path}"), body.to_string());
    }

    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn not_found(url: &str) -> HttpError {
        HttpError::Status {
            code: 404,
            message: "Not Found".into(),
            body: None,
            url: url.into(),
        }
    }
}

impl Transport for &FakeTransport {
    async fn get_text(&self, url: &str) -> crate::http::Result<String> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.gets
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| FakeTransport::not_found(url))
    }

    async fn post_json(&self, url: &str, _body: &Value) -> crate::http::Result<String> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Err(FakeTransport::not_found(url))
    }

    async fn download(
        &self,
        url: &str,
        _dest: &Path,
        _on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<Downloaded> {
        Err(ModrinthError::from(FakeTransport::not_found(url)))
    }
}

/// A Modrinth version JSON with one primary jar.
pub(crate) fn version_json(
    id: &str,
    project: &str,
    number: &str,
    jar: &str,
    bytes: &[u8],
    deps: Value,
) -> Value {
    json!({
        "id": id, "project_id": project, "name": number, "version_number": number,
        "game_versions": ["1.21"], "loaders": ["fabric"], "version_type": "release",
        "date_published": "2024-06-01T00:00:00Z",
        "files": [
            {"hashes": {"sha512": "0".repeat(128)}, "url": "https://cdn.modrinth.com/data/x/other.zip",
             "filename": "other.zip", "primary": false, "size": 1},
            {"hashes": {"sha512": sha512(bytes)},
             "url": format!("https://cdn.modrinth.com/data/{project}/versions/{id}/{jar}"),
             "filename": jar, "primary": true, "size": bytes.len()}
        ],
        "dependencies": deps,
    })
}

pub(crate) fn project_json(id: &str, slug: &str, title: &str) -> Value {
    json!({"id": id, "slug": slug, "title": title})
}
