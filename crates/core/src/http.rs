//! Shared HTTP client and error type.

use std::sync::OnceLock;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// User-Agent of every launcher request, e.g.
/// `CraftGameLauncher/1.0.0 (windows; x86_64)`. Carries no personal data.
pub fn user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| {
        format!(
            "CraftGameLauncher/{} ({}; {})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })
}

/// Modrinth requires an identifying User-Agent with a contact: the common
/// product token plus the project URL.
pub fn modrinth_user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| {
        format!(
            "{} (https://github.com/craftgame-net/minecraft-launcher)",
            user_agent()
        )
    })
}

/// HTTP failure, by kind.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// The server answered with a status outside 200..=299.
    #[error("Response code {code} ({message}) from {url}")]
    Status {
        code: u16,
        message: String,
        /// Body parsed as JSON when possible, otherwise the raw text.
        body: Option<Value>,
        url: String,
    },
    /// No response: DNS, connection or TLS failure.
    #[error("request to {url} received no response: {message}")]
    Request {
        /// Kind of failure, like a system error code.
        code: RequestCode,
        message: String,
        url: String,
    },
    #[error("request to {url} timed out")]
    Timeout { url: String },
    /// The body was not the expected JSON.
    #[error("unexpected response body from {url}: {message}")]
    Parse { message: String, url: String },
}

/// Why a request got no response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestCode {
    /// Name resolution failed (`ENOTFOUND`).
    Dns,
    /// The peer refused the connection (`ECONNREFUSED`).
    Refused,
    /// The connection was reset (`ECONNRESET`).
    Reset,
    /// Anything else, including TLS failures.
    Other,
}

impl RequestCode {
    /// Classifies a transport error by walking its source chain.
    pub fn of(err: &(dyn std::error::Error + 'static)) -> Self {
        let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
        while let Some(e) = cur {
            if let Some(io) = e.downcast_ref::<std::io::Error>() {
                match io.kind() {
                    std::io::ErrorKind::ConnectionRefused => return Self::Refused,
                    std::io::ErrorKind::ConnectionReset => return Self::Reset,
                    _ => {}
                }
            }
            let text = e.to_string().to_ascii_lowercase();
            if text.contains("dns error")
                || text.contains("failed to lookup address")
                || text.contains("name or service not known")
            {
                return Self::Dns;
            }
            cur = e.source();
        }
        Self::Other
    }
}

impl HttpError {
    fn from_reqwest(err: reqwest::Error, url: &str) -> Self {
        let url = url.to_owned();
        if err.is_timeout() {
            HttpError::Timeout { url }
        } else if err.is_decode() {
            HttpError::Parse {
                message: err.to_string(),
                url,
            }
        } else {
            HttpError::Request {
                code: RequestCode::of(&err),
                message: err.to_string(),
                url,
            }
        }
    }

    /// Status code, if the server answered.
    pub fn status(&self) -> Option<u16> {
        match self {
            HttpError::Status { code, .. } => Some(*code),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, HttpError>;

/// Process-wide client with the launcher User-Agent and default timeouts.
///
/// Long downloads should build their own request with a larger timeout.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(user_agent())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("failed to build the HTTP client")
    })
}

/// Parses a body leniently: empty → `None`,
/// valid JSON → the value, anything else → the raw string.
pub fn safe_json(text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    Some(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned())))
}

/// Sends a request and returns the body text; non-2xx is an error.
pub async fn send_text(request: reqwest::RequestBuilder, url: &str) -> Result<(u16, String)> {
    let response = request
        .send()
        .await
        .map_err(|e| HttpError::from_reqwest(e, url))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| HttpError::from_reqwest(e, url))?;
    if !status.is_success() {
        return Err(HttpError::Status {
            code: status.as_u16(),
            message: status.canonical_reason().unwrap_or("").to_owned(),
            body: safe_json(&text),
            url: url.to_owned(),
        });
    }
    Ok((status.as_u16(), text))
}

/// GET returning the body text.
pub async fn get_text(url: &str) -> Result<String> {
    send_text(client().get(url), url)
        .await
        .map(|(_, text)| text)
}

/// GET returning parsed JSON.
pub async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T> {
    let text = get_text(url).await?;
    parse_json(&text, url)
}

/// POST of a JSON body. Returns the status and the body, `None` when empty.
pub async fn post_json<B: serde::Serialize + ?Sized>(
    url: &str,
    body: &B,
) -> Result<(u16, Option<Value>)> {
    let (status, text) = send_text(client().post(url).json(body), url).await?;
    if text.is_empty() {
        return Ok((status, None));
    }
    Ok((status, Some(parse_json(&text, url)?)))
}

/// Parses `text` as JSON, mapping failures to [`HttpError::Parse`].
pub fn parse_json<T: DeserializeOwned>(text: &str, url: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| HttpError::Parse {
        message: e.to_string(),
        url: url.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_has_the_expected_shape() {
        let expected = format!(
            "CraftGameLauncher/{} ({}; {})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        assert_eq!(user_agent(), expected);
        assert!(user_agent().is_ascii());
        assert_eq!(
            modrinth_user_agent(),
            format!("{expected} (https://github.com/craftgame-net/minecraft-launcher)")
        );
    }

    #[test]
    fn request_code_walks_the_source_chain() {
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert_eq!(RequestCode::of(&refused), RequestCode::Refused);
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        assert_eq!(RequestCode::of(&reset), RequestCode::Reset);
        let dns = std::io::Error::other("dns error: failed to lookup address information");
        assert_eq!(RequestCode::of(&dns), RequestCode::Dns);
        assert_eq!(
            RequestCode::of(&std::io::Error::other("boom")),
            RequestCode::Other
        );
    }

    #[test]
    fn safe_json_keeps_raw_text() {
        assert_eq!(safe_json(""), None);
        assert_eq!(safe_json("{\"a\":1}"), Some(serde_json::json!({"a": 1})));
        assert_eq!(safe_json("oops"), Some(Value::String("oops".into())));
    }
}
