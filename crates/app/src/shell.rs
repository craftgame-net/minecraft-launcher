//! The state the UI receives from the app shell.
//!
//! Built once by [`crate::startup::run`] before GPUI starts. The UI gets an
//! `Rc<Shell>` in `ui::open_main_window`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;

use cgnml_core::config::SharedConfig;
use cgnml_core::distribution::{Distribution, DistributionApi, DistributionError};
use cgnml_core::lang::Lang;
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedReceiver;

/// Handles shared by all screens.
pub struct Shell {
    /// Loaded `config.json`; lock briefly, never across an `.await`.
    pub config: SharedConfig,
    #[allow(dead_code)] // the backend uses the global lang
    /// Bundled language strings (`lang.query("id", &[])`).
    pub lang: &'static Lang,
    /// Distribution loader and cache; warmed up at start.
    pub distribution: Arc<DistributionApi>,
    /// Handle of the background tokio runtime. Core futures need it.
    pub runtime: Handle,
    deep_links: RefCell<Option<UnboundedReceiver<String>>>,
    // Dropping the shell stops the runtime thread.
    pub(crate) _runtime_guard: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Shell {
    pub(crate) fn new(
        config: SharedConfig,
        lang: &'static Lang,
        distribution: Arc<DistributionApi>,
        runtime: Handle,
        deep_links: UnboundedReceiver<String>,
        guard: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Self {
        Shell {
            config,
            lang,
            distribution,
            runtime,
            deep_links: RefCell::new(Some(deep_links)),
            _runtime_guard: guard,
        }
    }

    /// Takes the stream of `cgnml://` URLs: the one from the command line
    /// (if any) first, then those forwarded by later launches. Returns
    /// `None` after the first call. Feed it to [`crate::bridge::forward`].
    pub fn take_deep_links(&self) -> Option<UnboundedReceiver<String>> {
        self.deep_links.borrow_mut().take()
    }

    #[allow(dead_code)]
    /// Runs `fut` on the tokio runtime; await the result on the GPUI
    /// executor (`cx.spawn(async move |cx| shell.spawn(f).await)`).
    pub fn spawn<F>(&self, fut: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.runtime.spawn(fut)
    }

    #[allow(dead_code)]
    /// Loads the distribution (remote, then disk cache), memoized.
    pub fn load_distribution(
        &self,
    ) -> impl std::future::Future<Output = Result<Arc<Distribution>, DistributionError>> + use<>
    {
        let api = self.distribution.clone();
        let handle = self
            .runtime
            .spawn(async move { api.get_distribution().await });
        async move { handle.await.unwrap_or(Err(DistributionError::Unavailable)) }
    }
}

/// Registers the bundled Golos Text (Regular, SemiBold, Bold). Call once
/// before opening a window; then use the family name `"Golos Text"`.
pub fn register_fonts(cx: &mut gpui::App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/GolosText-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/GolosText-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/GolosText-Bold.ttf")),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(target: "Startup", "Failed to register fonts: {e}");
    }
    #[cfg(debug_assertions)]
    register_debug_fonts(cx);
}

/// Debug builds only: loads every `.ttf`/`.otf` in `CGNML_FONT_DIR` so a font
/// can be tried out via `CGNML_FONT_FAMILY` / `CGNML_FONT_HEADING`.
#[cfg(debug_assertions)]
fn register_debug_fonts(cx: &mut gpui::App) {
    let Some(dir) = std::env::var_os("CGNML_FONT_DIR") else {
        return;
    };
    let mut fonts: Vec<Cow<'static, [u8]>> = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for path in entries.flatten().map(|e| e.path()) {
                let is_font = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf")
                });
                if is_font && let Ok(bytes) = std::fs::read(&path) {
                    fonts.push(Cow::Owned(bytes));
                }
            }
        }
        Err(e) => tracing::warn!(target: "Startup", "CGNML_FONT_DIR unreadable: {e}"),
    }
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(target: "Startup", "Failed to register debug fonts: {e}");
    }
}
