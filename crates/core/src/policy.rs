//! Remote launcher version gate.
//!
//! A tiny JSON policy tells launchers which versions must not run, so an
//! old launcher that cannot handle the current server list can be blocked
//! from the server side. The policy is fetched before, and independently
//! of, the strict server-list parse, and it is read leniently: unknown or
//! malformed fields are ignored, so it stays readable whatever the server
//! list schema becomes.
//!
//! ```json
//! {"minVersion":"0.16.0","blocked":["0.16.1"],"message":"text","url":"https://..."}
//! ```
//!
//! All fields are optional. Sources, in order: [`endpoints::LAUNCHER_POLICY`],
//! then the same fields at the top level of the server-list JSON, then the
//! last cached policy. When nothing is available the launcher is allowed
//! (fail open): a network error never locks users out.

use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::endpoints;
use crate::updater::parse_version;

/// File name of the cached policy inside the launcher directory.
pub const CACHE_FILE: &str = "launcher-policy.json";
const FETCH_TIMEOUT: Duration = Duration::from_secs(8);

/// The policy document. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    /// Versions below this are blocked.
    pub min_version: Option<String>,
    /// Exact versions that are blocked.
    pub blocked: Vec<String>,
    /// Text shown in the gate dialog.
    pub message: Option<String>,
    /// Download page opened when no update can be installed.
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateReason {
    BelowMinimum,
    Listed,
}

/// A launcher version that must not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub reason: GateReason,
    pub min_version: Option<String>,
    pub message: Option<String>,
    pub url: Option<String>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    let s = value.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

impl Policy {
    /// Lenient read of a JSON object (a policy file or a server-list
    /// document). `None` when the value is not an object. Fields of a wrong
    /// type are ignored.
    pub fn from_value(value: &Value) -> Option<Policy> {
        value.as_object()?;
        let blocked = value
            .get("blocked")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Some(Policy {
            min_version: text(value, "minVersion"),
            blocked,
            message: text(value, "message"),
            url: text(value, "url"),
        })
    }

    /// `Some` when `version` is below `minVersion` or listed in `blocked`.
    /// Unparsable versions (of the launcher or of the policy) never block.
    pub fn evaluate(&self, version: &str) -> Option<Gate> {
        let current = parse_version(version).ok()?;
        let reason = if self
            .min_version
            .as_deref()
            .and_then(|m| parse_version(m).ok())
            .is_some_and(|min| current < min)
        {
            GateReason::BelowMinimum
        } else if self
            .blocked
            .iter()
            .filter_map(|b| parse_version(b).ok())
            .any(|b| b == current)
        {
            GateReason::Listed
        } else {
            return None;
        };
        Some(Gate {
            reason,
            min_version: self.min_version.clone(),
            message: self.message.clone(),
            url: self.url.clone(),
        })
    }
}

/// Reads the policy fields of a raw server-list body, before any typed
/// parse. `None` when the body is not a JSON object.
pub fn from_server_list_text(body: &str) -> Option<Policy> {
    Policy::from_value(&serde_json::from_str(body.trim_start_matches('\u{feff}')).ok()?)
}

async fn fetch(url: &str) -> Option<String> {
    match tokio::time::timeout(FETCH_TIMEOUT, crate::http::get_text(url)).await {
        Ok(Ok(body)) => Some(body),
        Ok(Err(e)) => {
            tracing::warn!("Policy source {url} failed: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("Policy source {url} timed out");
            None
        }
    }
}

fn read_cache(dir: &Path) -> Option<Policy> {
    let bytes = std::fs::read(dir.join(CACHE_FILE)).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    Policy::from_value(value.get("policy")?)
}

fn write_cache(dir: &Path, policy: &Policy) {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let doc = serde_json::json!({"fetchedAt": at, "policy": policy});
    let result = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(dir.join(CACHE_FILE), doc.to_string()));
    if let Err(e) = result {
        tracing::warn!("Failed to cache the launcher policy: {e}");
    }
}

/// Finds the current policy: dedicated URL, server list, cache, in order.
/// A fresh policy is cached. `None` when nothing is available.
pub async fn resolve(dir: &Path, policy_url: &str, server_list_url: &str) -> Option<Policy> {
    let fresh = match fetch(policy_url)
        .await
        .and_then(|b| from_server_list_text(&b))
    {
        Some(p) => Some(p),
        None => fetch(server_list_url)
            .await
            .and_then(|b| from_server_list_text(&b)),
    };
    match fresh {
        Some(p) => {
            write_cache(dir, &p);
            Some(p)
        }
        None => {
            let cached = read_cache(dir);
            tracing::warn!(
                "No policy source reachable, {}",
                if cached.is_some() {
                    "using the cached policy"
                } else {
                    "allowing"
                }
            );
            cached
        }
    }
}

/// [`resolve`] and [`Policy::evaluate`] with explicit sources.
pub async fn check_with(
    dir: &Path,
    policy_url: &str,
    server_list_url: &str,
    version: &str,
) -> Option<Gate> {
    resolve(dir, policy_url, server_list_url)
        .await?
        .evaluate(version)
}

/// Checks [`crate::VERSION`] against the production sources.
pub async fn check(dir: &Path) -> Option<Gate> {
    check_with(
        dir,
        endpoints::LAUNCHER_POLICY,
        endpoints::SERVER_LIST,
        crate::VERSION,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distribution::test_server::{Reply, serve};
    use serde_json::json;

    fn policy(v: Value) -> Policy {
        Policy::from_value(&v).unwrap()
    }

    #[test]
    fn parses_leniently() {
        let p = policy(json!({"minVersion":"0.16.0","blocked":["0.16.1",5,null],
            "message":" hi ","url":"","extra":{"a":1}}));
        assert_eq!(p.min_version.as_deref(), Some("0.16.0"));
        assert_eq!(p.blocked, ["0.16.1"]);
        assert_eq!(p.message.as_deref(), Some("hi"));
        assert_eq!(p.url, None);
        // Wrong types are ignored, not fatal.
        let p = policy(json!({"minVersion":16,"blocked":"x","message":[]}));
        assert_eq!(p, Policy::default());
        assert!(Policy::from_value(&json!([1])).is_none());
        assert!(from_server_list_text("<html>").is_none());
        assert!(from_server_list_text("\u{feff}{}").is_some());
    }

    #[test]
    fn compares_versions() {
        let p = policy(json!({"minVersion":"0.16.0","blocked":["v0.17.1"],"message":"m"}));
        let g = p.evaluate("0.15.12").unwrap();
        assert_eq!(g.reason, GateReason::BelowMinimum);
        assert_eq!(g.message.as_deref(), Some("m"));
        assert!(p.evaluate("0.16.0").is_none());
        assert!(p.evaluate("0.16.0-beta.1").is_some());
        assert_eq!(p.evaluate("0.17.1").unwrap().reason, GateReason::Listed);
        assert!(p.evaluate("0.17.2").is_none());
        assert!(Policy::default().evaluate("0.0.1").is_none());
    }

    #[test]
    fn bad_versions_never_block() {
        let p = policy(json!({"minVersion":"soon","blocked":["??"]}));
        assert!(p.evaluate("0.1.0").is_none());
        let p = policy(json!({"minVersion":"9.0.0"}));
        assert!(p.evaluate("garbage").is_none());
    }

    #[tokio::test]
    async fn dedicated_url_wins_and_is_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let srv = serve(|path, _| match path {
            "/policy" => Reply::Ok(200, br#"{"minVersion":"2.0.0"}"#.to_vec()),
            _ => Reply::Ok(200, br#"{"minVersion":"0.0.1"}"#.to_vec()),
        })
        .await;
        let (p, l) = (format!("{}/policy", srv.base), format!("{}/list", srv.base));
        assert!(check_with(tmp.path(), &p, &l, "1.0.0").await.is_some());
        assert_eq!(srv.hits(), 1);
        let cached = read_cache(tmp.path()).unwrap();
        assert_eq!(cached.min_version.as_deref(), Some("2.0.0"));
        let doc: Value =
            serde_json::from_slice(&std::fs::read(tmp.path().join(CACHE_FILE)).unwrap()).unwrap();
        assert!(doc["fetchedAt"].as_u64().is_some());
    }

    #[tokio::test]
    async fn falls_back_to_the_server_list_fields() {
        let tmp = tempfile::tempdir().unwrap();
        // The list has a schema the typed parser would reject; fields still read.
        let srv = serve(|path, _| match path {
            "/list" => Reply::Ok(
                200,
                br#"{"minVersion":"2.0.0","servers":"new schema","message":"upd"}"#.to_vec(),
            ),
            _ => Reply::Ok(404, b"<html>".to_vec()),
        })
        .await;
        let (p, l) = (format!("{}/policy", srv.base), format!("{}/list", srv.base));
        let gate = check_with(tmp.path(), &p, &l, "1.0.0").await.unwrap();
        assert_eq!(gate.message.as_deref(), Some("upd"));
        // A non-object body from the dedicated URL also falls through.
        let srv = serve(|path, _| match path {
            "/policy" => Reply::Ok(200, b"[]".to_vec()),
            _ => Reply::Ok(200, br#"{"servers":[]}"#.to_vec()),
        })
        .await;
        let (p, l) = (format!("{}/policy", srv.base), format!("{}/list", srv.base));
        assert!(check_with(tmp.path(), &p, &l, "1.0.0").await.is_none());
    }

    #[tokio::test]
    async fn fails_open_and_uses_the_cache_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let srv = serve(|_, _| Reply::Drop).await;
        let (p, l) = (format!("{}/policy", srv.base), format!("{}/list", srv.base));
        // No source, no cache: allowed.
        assert!(check_with(tmp.path(), &p, &l, "0.0.1").await.is_none());
        // Cached block survives an outage.
        write_cache(tmp.path(), &policy(json!({"minVersion":"1.0.0"})));
        assert!(check_with(tmp.path(), &p, &l, "0.0.1").await.is_some());
        assert!(check_with(tmp.path(), &p, &l, "1.0.0").await.is_none());
        // A corrupt cache is ignored.
        std::fs::write(tmp.path().join(CACHE_FILE), "{oops").unwrap();
        assert!(check_with(tmp.path(), &p, &l, "0.0.1").await.is_none());
    }

    #[tokio::test]
    async fn fresh_policy_replaces_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        write_cache(tmp.path(), &policy(json!({"minVersion":"9.0.0"})));
        let srv = serve(|_, _| Reply::Ok(200, b"{}".to_vec())).await;
        let (p, l) = (format!("{}/policy", srv.base), format!("{}/list", srv.base));
        assert!(check_with(tmp.path(), &p, &l, "1.0.0").await.is_none());
        assert_eq!(read_cache(tmp.path()).unwrap(), Policy::default());
    }
}
