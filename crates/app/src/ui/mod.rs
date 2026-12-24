//! GPUI user interface of the launcher.
//!
//! ```text
//! mod.rs        open_main_window, module wiring
//! model.rs      plain view-model structs (what the screens render)
//! backend.rs    UiAction / UiEvent / Backend trait: the only door to the rest of the app
//! mock.rs       demo Backend with fake data for every screen
//! app.rs        root view: event handling, fades, frame bar, layers
//! screens/      splash, login options, waiting, landing, settings, overlays
//! widgets/      buttons, toggle, slider, icons, text input, tooltips
//! richtext.rs   lang HTML subset (br, strong, em, a) renderer
//! strings.rs    lang lookups
//! theme.rs      brand colours and metrics
//! assets.rs     embedded logo, skin URL
//! ```

pub mod app;
pub mod assets;
pub mod backend;
pub mod http;
pub mod mock;
pub mod model;
pub mod motion;
pub mod richtext;
mod screens;
pub mod strings;
pub mod theme;
pub mod widgets;

use std::rc::Rc;

use gpui::{
    App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, prelude::*, px, size,
};

pub use backend::Backend;

/// Opens the frameless 540x720 launcher window driven by `backend`.
pub fn open_window_with_backend(cx: &mut App, backend: Rc<dyn Backend>) {
    widgets::input::init(cx);
    // A native close (Windows caption button) must end the process too.
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    #[allow(unused_mut)]
    let mut dims = (theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT);
    // Debug only: `CGNML_WINDOW_SIZE=1920x1080` opens a larger window to
    // check the layout the way a tiling window manager would show it.
    #[cfg(debug_assertions)]
    if let Some((w, h)) = std::env::var("CGNML_WINDOW_SIZE")
        .ok()
        .and_then(|v| v.split_once('x').map(|(w, h)| (w.parse(), h.parse())))
        .and_then(|(w, h)| Some((w.ok()?, h.ok()?)))
    {
        dims = (w, h);
    }
    let bounds = Bounds::centered(None, size(px(dims.0), px(dims.1)), cx);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(strings::ejs("app.title").into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            window_background: WindowBackgroundAppearance::Opaque,
            window_decorations: Some(WindowDecorations::Client),
            is_resizable: false,
            // On Windows, GPUI adds a wrong border size to the minimum after a settings
            // change while minimized, so the window would grow on restore.
            window_min_size: (!cfg!(windows))
                .then(|| size(px(theme::WINDOW_WIDTH), px(theme::WINDOW_HEIGHT))),
            app_owns_titlebar_drag: true,
            app_id: Some("craftgame-launcher".into()),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| app::Launcher::new(backend, window, cx)),
    );
    opened.detach_and_log_err(cx);
    cx.activate(true);
}

/// Opens the demo window with mock data (scenario from `CGNML_UI_MOCK`).
pub fn open_mock_window(cx: &mut App) {
    open_window_with_backend(cx, Rc::new(mock::MockBackend::from_env()));
}

/// Keeps the shell, and with it the tokio runtime, alive until the app exits.
struct ShellKeepAlive(#[allow(dead_code)] Rc<crate::shell::Shell>);

impl gpui::Global for ShellKeepAlive {}

/// Entry point used by `main`: the window runs on the real backend over
/// `shell`. `CGNML_UI_MOCK=<scenario>` switches to the demo backend.
pub fn open_main_window(cx: &mut App, shell: Rc<crate::shell::Shell>) {
    http::install(cx, shell.runtime.clone());
    cx.set_global(ShellKeepAlive(shell.clone()));
    if std::env::var_os("CGNML_UI_MOCK").is_some() {
        open_mock_window(cx);
    } else {
        open_window_with_backend(cx, Rc::new(crate::backend::AppBackend::new(&shell)));
    }
}
