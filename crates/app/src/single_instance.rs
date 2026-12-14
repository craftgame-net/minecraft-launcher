//! Single instance lock and deep-link forwarding over a local socket.
//!
//! The first process listens on a local socket. A later process connects,
//! sends one line (the `cgnml://` URL, or an empty line) and exits.

use std::io::{BufRead, BufReader, Write};

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Listener, ListenerOptions, Name, Stream, ToFsName,
    ToNsName, prelude::*,
};
use tokio::sync::mpsc::UnboundedSender;

const TARGET: &str = "SingleInstance";

/// Result of [`acquire`].
pub enum Instance {
    /// This process is the primary one and owns the listener.
    Primary(Listener),
    /// Another instance is running and got the message.
    Forwarded,
}

fn socket_name() -> std::io::Result<Name<'static>> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    let base = format!("craftgame-launcher-{user}.sock");
    if GenericNamespaced::is_supported() {
        base.to_ns_name::<GenericNamespaced>()
    } else {
        std::env::temp_dir()
            .join(base)
            .to_fs_name::<GenericFilePath>()
    }
}

/// Sends `url` (or an empty line) to the running instance.
fn forward(url: Option<&str>) -> std::io::Result<()> {
    let mut stream = Stream::connect(socket_name()?)?;
    stream.write_all(url.unwrap_or("").as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()
}

/// Becomes the primary instance or forwards `url` to the existing one.
pub fn acquire(url: Option<&str>) -> std::io::Result<Instance> {
    if forward(url).is_ok() {
        return Ok(Instance::Forwarded);
    }
    let create = || {
        ListenerOptions::new()
            .name(socket_name()?)
            .try_overwrite(true)
            .create_sync()
    };
    match create() {
        Ok(listener) => Ok(Instance::Primary(listener)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Lost a start-up race with another process: it is primary now.
            forward(url)?;
            Ok(Instance::Forwarded)
        }
        Err(e) => Err(e),
    }
}

/// Serves incoming connections on a thread; each non-empty line goes to `tx`.
pub fn serve(listener: Listener, tx: UnboundedSender<String>) {
    let spawned = std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let conn = match conn {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!(target: TARGET, "Accept failed: {e}");
                        continue;
                    }
                };
                let mut line = String::new();
                if BufReader::new(conn).read_line(&mut line).is_err() {
                    continue;
                }
                let line = line.trim();
                // Only deep links pass: anything else is ignored.
                if line.starts_with("cgnml://") && tx.send(line.to_owned()).is_err() {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(target: TARGET, "Could not start the listener thread: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_name_builds() {
        assert!(socket_name().is_ok());
    }
}
