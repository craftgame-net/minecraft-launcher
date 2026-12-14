//! GPUI HTTP client for remote images (background, server icons, skins).
//!
//! GPUI ships no real client. This one forwards GET requests to the shared
//! `cgnml_core::http` client on the tokio runtime of the shell.

use std::sync::{Arc, OnceLock};

use gpui::App;
use gpui::http_client::{AsyncBody, HttpClient, Response, Url, http::HeaderValue};
use tokio::runtime::Handle;

struct RemoteImages {
    runtime: Handle,
    user_agent: HeaderValue,
}

impl HttpClient for RemoteImages {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: gpui::http_client::Request<AsyncBody>,
    ) -> futures_boxed::BoxFuture<anyhow::Result<Response<AsyncBody>>> {
        let url = req.uri().to_string();
        let runtime = self.runtime.clone();
        Box::pin(async move {
            let job = runtime.spawn(async move {
                let response = cgnml_core::http::client().get(&url).send().await?;
                let status = response.status().as_u16();
                let bytes = response.bytes().await?;
                anyhow::Ok((status, bytes))
            });
            let (status, bytes) = job.await??;
            Ok(Response::builder()
                .status(status)
                .body(AsyncBody::from_bytes(bytes))?)
        })
    }
}

mod futures_boxed {
    use std::future::Future;
    use std::pin::Pin;
    pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
}

static RUNTIME: OnceLock<Handle> = OnceLock::new();

/// Tokio runtime of the shell, for futures that need it (set by `install`).
pub fn runtime() -> Option<Handle> {
    RUNTIME.get().cloned()
}

/// Installs the client; call before opening the window.
pub fn install(cx: &mut App, runtime: Handle) {
    let _ = RUNTIME.set(runtime.clone());
    cx.set_http_client(Arc::new(RemoteImages {
        runtime,
        user_agent: HeaderValue::from_str(cgnml_core::http::user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static("CraftGameLauncher")),
    }));
}
