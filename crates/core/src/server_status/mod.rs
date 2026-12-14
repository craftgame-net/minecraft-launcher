//! Server list ping.

pub mod protocol;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use protocol::{ProtocolError, Reader};

/// Protocol version sent in the handshake.
pub const DEFAULT_PROTOCOL: i32 = 47;
pub const DEFAULT_PORT: u16 = 25565;
/// Idle timeout of the socket.
pub const TIMEOUT: Duration = Duration::from_millis(5000);
/// The UI refreshes the status this often.
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(300_000);
/// Most reads accepted for one response (the first one included).
const MAX_READS: usize = 6;

/// Failure of [`get_server_status`].
#[derive(Debug, thiserror::Error)]
pub enum StatusError {
    #[error("Server Status Socket timed out ({host}:{port})")]
    Timeout { host: String, port: u16 },
    #[error("Server {host}:{port} not found!")]
    NotFound { host: String, port: u16 },
    #[error("Server {host}:{port} refused to connect, is the port correct?")]
    Refused { host: String, port: u16 },
    #[error("Invalid response. Expected packet type 0, received {0}!")]
    InvalidPacket(i32),
    #[error("Data read from {host}:{port} exceeded 5 iterations, closing connection.")]
    TooManyReads { host: String, port: u16 },
    #[error("Failed to parse server status JSON")]
    Parse,
    #[error("connection closed before the full response arrived")]
    Closed,
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Player counts from the status JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Players {
    #[serde(default)]
    pub online: i64,
    #[serde(default)]
    pub max: i64,
}

/// Parsed status response.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerStatus {
    /// `players`, if the server sent it. The UI shows `online/max`.
    pub players: Option<Players>,
    /// Always an object: a plain-string description is wrapped as `{"text": …}`.
    pub description: Value,
    /// Time of retrieval, ms since the Unix epoch.
    pub retrieved_at: u64,
    /// Full normalised JSON.
    pub raw: Value,
}

impl ServerStatus {
    /// Normalises the status JSON.
    pub fn from_json(mut raw: Value, retrieved_at: u64) -> Self {
        if let Some(obj) = raw.as_object_mut() {
            if let Some(Value::String(text)) = obj.get("description") {
                let wrapped = serde_json::json!({ "text": text });
                obj.insert("description".into(), wrapped);
            }
            obj.insert("retrievedAt".into(), Value::from(retrieved_at));
        }
        let players = raw
            .get("players")
            .and_then(|p| serde_json::from_value(p.clone()).ok());
        let description = raw.get("description").cloned().unwrap_or(Value::Null);
        Self {
            players,
            description,
            retrieved_at,
            raw,
        }
    }

    /// `"online/max"`, as shown in the landing screen.
    pub fn players_label(&self) -> Option<String> {
        self.players
            .as_ref()
            .map(|p| format!("{}/{}", p.online, p.max))
    }
}

/// Splits a distribution address `host[:port]`; the port defaults to 25565.
pub fn split_address(address: &str) -> (String, Option<u16>) {
    match address.split_once(':') {
        Some((host, port)) => (host.to_owned(), port.parse().ok()),
        None => (address.to_owned(), Some(DEFAULT_PORT)),
    }
}

/// Resolves `_minecraft._tcp.<hostname>`; the first record wins. Errors
/// and empty answers yield `None`. IP literals are not looked up.
pub async fn resolve_srv(hostname: &str) -> Option<(String, u16)> {
    use hickory_resolver::proto::rr::RData;

    if hostname.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let resolver = hickory_resolver::TokioResolver::builder_tokio()
        .ok()?
        .build()
        .ok()?;
    let lookup = tokio::time::timeout(
        TIMEOUT,
        resolver.srv_lookup(format!("_minecraft._tcp.{hostname}")),
    )
    .await
    .ok()?
    .ok()?;
    lookup
        .answers()
        .iter()
        .find_map(|record| match &record.data {
            RData::SRV(srv) => {
                let target = srv.target.to_utf8();
                Some((target.trim_end_matches('.').to_owned(), srv.port))
            }
            _ => None,
        })
}

/// Pings a server and returns its status.
///
/// The SRV record, when present, replaces both host and port. Every connect
/// and read is bounded by [`TIMEOUT`].
pub async fn get_server_status(
    protocol: i32,
    hostname: &str,
    port: u16,
) -> Result<ServerStatus, StatusError> {
    let (host, port) = resolve_srv(hostname)
        .await
        .unwrap_or_else(|| (hostname.to_owned(), port));
    let timeout = || StatusError::Timeout {
        host: host.clone(),
        port,
    };

    let mut stream = tokio::time::timeout(TIMEOUT, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| timeout())?
        .map_err(|e| map_connect_error(e, &host, port))?;

    let mut request = protocol::handshake(protocol, &host, port);
    request.extend(protocol::status_request());
    tokio::time::timeout(TIMEOUT, stream.write_all(&request))
        .await
        .map_err(|_| timeout())??;

    let mut data = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    for _ in 0..MAX_READS {
        let n = tokio::time::timeout(TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| timeout())??;
        if n == 0 {
            return Err(StatusError::Closed);
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(json) = parse_response(&data)? {
            let _ = stream.shutdown().await;
            return Ok(ServerStatus::from_json(json, now_ms()));
        }
    }
    Err(StatusError::TooManyReads { host, port })
}

/// Parses the status response once all announced bytes are in `data`;
/// `Ok(None)` means more data is needed.
///
/// Extra trailing bytes are ignored.
pub fn parse_response(data: &[u8]) -> Result<Option<Value>, StatusError> {
    let mut r = Reader::new(data);
    let length = match r.read_var_int() {
        Ok(len) => len,
        Err(ProtocolError::UnexpectedEof) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let header = r.position();
    let id = match r.read_var_int() {
        Ok(id) => id,
        Err(ProtocolError::UnexpectedEof) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if id != 0 {
        return Err(StatusError::InvalidPacket(id));
    }
    let total = header + usize::try_from(length).map_err(|_| StatusError::Parse)?;
    if data.len() < total {
        return Ok(None);
    }
    let mut body = Reader::new(&data[..total]);
    body.read_var_int()?;
    body.read_var_int()?;
    let text = body.read_string()?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|_| StatusError::Parse)
}

fn map_connect_error(err: std::io::Error, host: &str, port: u16) -> StatusError {
    let (host, port) = (host.to_owned(), port);
    match err.kind() {
        std::io::ErrorKind::ConnectionRefused => StatusError::Refused { host, port },
        // DNS failures surface as `Other`/`NotFound` with a resolver message.
        std::io::ErrorKind::NotFound => StatusError::NotFound { host, port },
        _ if err.to_string().contains("failed to lookup address") => {
            StatusError::NotFound { host, port }
        }
        _ => StatusError::Io(err),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{packet, write_string, write_var_int};

    fn response(json: &str) -> Vec<u8> {
        let mut body = Vec::new();
        write_var_int(&mut body, 0);
        write_string(&mut body, json);
        packet(&body)
    }

    #[test]
    fn parses_a_complete_response_and_waits_for_partial_ones() {
        let bytes = response(r#"{"players":{"online":3,"max":100},"description":"Hi"}"#);
        assert!(parse_response(&bytes[..bytes.len() - 1]).unwrap().is_none());
        assert!(parse_response(&bytes[..1]).unwrap().is_none());
        let mut extra = bytes.clone();
        extra.extend([1, 2, 3]);
        let json = parse_response(&extra).unwrap().unwrap();
        let status = ServerStatus::from_json(json, 42);
        assert_eq!(status.players_label().as_deref(), Some("3/100"));
        assert_eq!(status.description, serde_json::json!({"text": "Hi"}));
        assert_eq!(status.raw["retrievedAt"], 42);
    }

    #[test]
    fn rejects_other_packet_ids_and_bad_json() {
        let mut body = Vec::new();
        write_var_int(&mut body, 1);
        assert!(matches!(
            parse_response(&packet(&body)),
            Err(StatusError::InvalidPacket(1))
        ));
        assert!(matches!(
            parse_response(&response("{oops")),
            Err(StatusError::Parse)
        ));
    }

    #[test]
    fn splits_addresses() {
        assert_eq!(
            split_address("mc.example"),
            ("mc.example".into(), Some(25565))
        );
        assert_eq!(
            split_address("mc.example:25570"),
            ("mc.example".into(), Some(25570))
        );
        assert_eq!(split_address("mc.example:x"), ("mc.example".into(), None));
    }

    #[test]
    fn error_messages_match_the_js_launcher() {
        let e = StatusError::Refused {
            host: "h".into(),
            port: 1,
        };
        assert_eq!(
            e.to_string(),
            "Server h:1 refused to connect, is the port correct?"
        );
        let e = StatusError::Timeout {
            host: "h".into(),
            port: 1,
        };
        assert_eq!(e.to_string(), "Server Status Socket timed out (h:1)");
    }

    #[tokio::test]
    async fn pings_a_local_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 256];
            let n = sock.read(&mut buf).await.unwrap();
            let bytes = response(r#"{"players":{"online":1,"max":20},"description":{"text":"x"}}"#);
            // Send in two writes to exercise reassembly.
            sock.write_all(&bytes[..5]).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            sock.write_all(&bytes[5..]).await.unwrap();
            buf.truncate(n);
            buf
        });
        // An IP literal has no SRV record, so the lookup fails fast.
        let status = get_server_status(DEFAULT_PROTOCOL, "127.0.0.1", port)
            .await
            .unwrap();
        assert_eq!(status.players, Some(Players { online: 1, max: 20 }));
        let sent = server.await.unwrap();
        assert_eq!(sent[1], 0x00);
        assert_eq!(*sent.last().unwrap(), 0x00);
    }
}
