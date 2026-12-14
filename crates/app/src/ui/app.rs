//! Root view: owns the model, applies backend events, draws the shared layers
//! (background, frame bar, splash, overlay) and delegates to the screens.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, CursorStyle, ElementId, Entity, FocusHandle, Focusable, Image,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollHandle, SharedString,
    Window, WindowControlArea, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};

use super::backend::{Backend, UiAction, UiEvent};
use super::model::*;
use super::motion;
use super::theme;
use super::widgets::icons::{Icon, icon};
use super::widgets::input::{InputChanged, InputKind, TextInput};
use super::widgets::slider::{BoundsCell, new_bounds_cell};
use super::{assets, strings};

/// Old screen fades out, then the new one fades in and drifts up.
const VIEW_OUT: Duration = theme::MOTION_BASE;
const VIEW_IN: Duration = theme::MOTION_SLOW;
/// Enter/exit of the brand layer (logo + dim): one clock, the same as the
/// cross-fade of the views around it.
const BRAND_FADE: Duration = theme::MOTION_SLOW;
/// Longest the splash waits for the background image after startup.
const BACKDROP_WAIT: Duration = Duration::from_millis(960);
/// Period of the idle pulse of the logo on the waiting screen.
const PULSE_PERIOD: Duration = Duration::from_millis(2000);
pub(super) const OVERLAY_FADE: Duration = theme::MOTION_BASE;
/// Pause after the last keystroke before Modrinth is asked.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(400);

/// A view switch in progress (out, then in).
pub(super) struct ViewFade {
    pub from: Option<View>,
    pub to: View,
    pub start: Instant,
}

impl ViewFade {
    /// Fades that involve the brand layer (first screen, to or from the
    /// waiting screen) are one cross-fade; the others fade out, then in.
    fn cross(&self) -> bool {
        self.from.is_none() || self.from == Some(View::Waiting) || self.to == View::Waiting
    }

    fn total(&self) -> Duration {
        if self.cross() {
            VIEW_IN
        } else {
            VIEW_OUT + VIEW_IN
        }
    }
}

/// The layer that holds the logo and the dim behind it. It is one element
/// with one opacity, so the logo and the dim always enter and leave together.
#[derive(Clone, Copy)]
struct Brand {
    shown: bool,
    from: f32,
    start: Instant,
}

impl Brand {
    fn value(&self) -> f32 {
        let to = f32::from(u8::from(self.shown));
        let p = motion::ease_out(ratio(self.start.elapsed(), BRAND_FADE));
        self.from + (to - self.from) * p
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RamSlider {
    Max,
    Min,
}

/// Both renders of one skin texture.
#[derive(Clone)]
pub(super) struct SkinImages {
    pub figure: Arc<Image>,
    /// Decoded up front: `img(Arc<Image>)` decodes on first paint, which
    /// would leave the tile empty while the dissolve is already running.
    pub head: Arc<gpui::RenderImage>,
}

pub struct Launcher {
    pub(super) model: AppModel,
    pub(super) backend: Rc<dyn Backend>,
    pub(super) logo: Arc<Image>,
    /// Steve head shown on the landing until the real one is ready.
    pub(super) placeholder_head: Arc<gpui::RenderImage>,
    /// Rendered skins by account uuid. `None` while loading or when the
    /// skin is unavailable (the card shows a placeholder, the landing the
    /// logo).
    pub(super) skins: std::collections::HashMap<String, Option<SkinImages>>,
    pub(super) width_input: Entity<TextInput>,
    pub(super) height_input: Entity<TextInput>,
    pub(super) jvm_input: Entity<TextInput>,
    pub(super) slider_cells: [BoundsCell; 2],
    pub(super) slider_drag: Option<RamSlider>,
    /// Height of our frame bar; 0 when the system draws the title bar.
    pub(super) bar: f32,
    pub(super) shader_open: bool,
    pub(super) modrinth_input: Entity<TextInput>,
    /// Sequence number of the latest search request; older answers are dropped.
    pub(super) modrinth_seq: u64,
    /// Project whose uninstall waits for confirmation (it has dependents).
    pub(super) modrinth_confirm: Option<String>,
    pub(super) fade: Option<ViewFade>,
    pub(super) ready_at: Option<Instant>,
    /// Brand layer (logo + dim): where it is heading and where it started.
    brand: Brand,
    /// When the background image finished loading (it then fades in).
    bg_loaded_at: Option<Instant>,
    /// Background file handed over by the backend.
    background: Option<std::path::PathBuf>,
    /// Previous background, kept under the new one while it fades in.
    old_background: Option<std::path::PathBuf>,
    started: Instant,
    pub(super) overlay_at: Option<Instant>,
    /// Overlay that was just closed, kept on screen while it fades out.
    pub(super) closing: Option<(Overlay, Instant)>,
    /// Scroll position of the server select list (kept in view on Up/Down).
    pub(super) server_scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Launcher {
    pub fn new(backend: Rc<dyn Backend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let width_input = cx.new(|cx| TextInput::new(InputKind::Number, "0", cx));
        let height_input = cx.new(|cx| TextInput::new(InputKind::Number, "0", cx));
        let jvm_input = cx.new(|cx| TextInput::new(InputKind::Text, "", cx));
        for input in [&width_input, &height_input, &jvm_input] {
            cx.subscribe(input, |_, _, _: &InputChanged, cx| cx.notify())
                .detach();
        }
        let modrinth_input = cx.new(|cx| {
            TextInput::new(InputKind::Text, strings::MR_SEARCH_PLACEHOLDER, cx).clearable(true)
        });
        cx.subscribe(&modrinth_input, |this, _, _: &InputChanged, cx| {
            this.schedule_modrinth_search(cx);
        })
        .detach();

        let (tx, rx) = async_channel::unbounded();
        backend.connect(Arc::new(move |event| {
            let _ = tx.try_send(event);
        }));
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.apply(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus = cx.focus_handle();
        focus.focus(window, cx);

        Self {
            model: AppModel::default(),
            backend,
            logo: assets::logo(),
            placeholder_head: assets::steve_head()
                .to_image_data(cx.svg_renderer())
                .expect("the bundled Steve head decodes"),
            skins: Default::default(),
            width_input,
            height_input,
            jvm_input,
            slider_cells: [new_bounds_cell(), new_bounds_cell()],
            slider_drag: None,
            bar: theme::FRAME_BAR_HEIGHT,
            shader_open: false,
            modrinth_input,
            modrinth_seq: 0,
            modrinth_confirm: None,
            fade: None,
            ready_at: None,
            brand: Brand {
                shown: true,
                from: 1.0,
                start: Instant::now(),
            },
            bg_loaded_at: None,
            background: None,
            old_background: None,
            started: Instant::now(),
            overlay_at: None,
            closing: None,
            server_scroll: ScrollHandle::new(),
            focus,
        }
    }

    pub(super) fn send(&self, action: UiAction) {
        // A second launch while the game runs is refused here and in the backend.
        if matches!(action, UiAction::Launch) && self.model.landing.launch == LaunchState::Running {
            return;
        }
        self.backend.dispatch(action);
    }

    /// Applies one backend event.
    pub fn apply(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        match event {
            UiEvent::Ready(view) => {
                self.model.phase = Phase::Ready;
                self.ready_at = Some(Instant::now());
                motion::clear_hover();
                self.model.view = view;
                self.fade = Some(ViewFade {
                    from: None,
                    to: view,
                    start: Instant::now(),
                });
            }
            UiEvent::SetView(view) => self.set_view(view),
            UiEvent::SetUser(user) => {
                self.model.landing.user_name = user.as_ref().map(|u| u.display_name.clone());
                self.model.landing.user_uuid = user.as_ref().map(|u| u.uuid.clone());
                if let Some(user) = user {
                    self.request_skin(user.uuid, user.display_name, cx);
                }
            }
            UiEvent::SetOffline(offline) => self.model.landing.offline = offline,
            UiEvent::SetServers { servers, selected } => {
                self.model.landing.servers = servers;
                self.model.landing.selected_server = selected;
            }
            UiEvent::Background(path) => {
                // Chosen once per run; a repeat of the same file changes nothing.
                if self.background != path {
                    // A shown image stays beneath the new one (crossfade).
                    self.old_background = self
                        .bg_loaded_at
                        .and(self.background.take())
                        .or(self.old_background.take());
                    self.background = path;
                    self.bg_loaded_at = None;
                }
            }
            UiEvent::SetServerStatus(status) => self.model.landing.status = status,
            UiEvent::SetLaunch(state) => {
                motion::clear_hover();
                self.model.landing.launch = state;
            }
            UiEvent::SettingsLoaded(settings) => self.load_settings(*settings, cx),
            UiEvent::SetSettingsTab(tab) => self.model.settings_tab = tab,
            UiEvent::JavaExecInfo { path, info } => {
                self.model.settings.java.executable = path;
                self.model.settings.java.exec_info = info;
            }
            UiEvent::SetShaderpacks(shaders) => self.model.settings.shaders = shaders,
            UiEvent::SetUpdate(update) => self.model.update = update,
            UiEvent::ModrinthOverview {
                target,
                installed,
                ignored,
            } => {
                let changed = self.model.modrinth.target != target;
                let m = &mut self.model.modrinth;
                m.target = target;
                if changed {
                    m.hits.clear();
                }
                m.installed = installed;
                m.ignored = ignored;
                if let Some(id) = self.modrinth_confirm.clone()
                    && !self
                        .model
                        .modrinth
                        .installed
                        .iter()
                        .any(|e| e.project_id == id)
                {
                    self.modrinth_confirm = None;
                }
                // The result list stays empty until the user types a query; a
                // new target only repeats a search that is already in the box.
                if changed {
                    self.schedule_modrinth_search(cx);
                }
            }
            UiEvent::ModrinthResults { seq, hits } => {
                if seq == self.modrinth_seq {
                    self.model.modrinth.hits = hits;
                    self.model.modrinth.searching = false;
                }
            }
            UiEvent::ModrinthSearchFailed { seq, message } => {
                if seq == self.modrinth_seq {
                    self.model.modrinth.searching = false;
                    self.model.modrinth.hits.clear();
                    self.model.modrinth.error = Some(message);
                }
            }
            UiEvent::ModrinthProgress(progress) => self.model.modrinth.progress = progress,
            UiEvent::ModrinthError(error) => self.model.modrinth.error = error,
            UiEvent::ShowDialog(spec) => {
                if self.model.phase == Phase::Splash && self.ready_at.is_none() {
                    // Fatal startup error: fade the splash out behind the dialog.
                    self.ready_at = Some(Instant::now());
                }
                self.open_overlay(Overlay::Dialog(spec));
            }
            UiEvent::ShowServerSelect => self.open_server_select(),
            UiEvent::CloseOverlay => self.close_overlay(),
        }
        cx.notify();
    }

    /// Debounced Modrinth search: only the request that is still the latest
    /// after the pause reaches the backend, which drops older ones as well.
    pub(super) fn schedule_modrinth_search(&mut self, cx: &mut Context<Self>) {
        if self.model.modrinth.target.is_none() {
            return;
        }
        self.modrinth_seq += 1;
        let seq = self.modrinth_seq;
        if self.modrinth_input.read(cx).text().trim().is_empty() {
            // Empty box: no results and no request; the bump above drops
            // answers to older queries.
            self.model.modrinth.hits.clear();
            self.model.modrinth.searching = false;
            self.model.modrinth.error = None;
            cx.notify();
            return;
        }
        self.model.modrinth.searching = true;
        self.model.modrinth.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.modrinth_seq == seq {
                    let query = this.modrinth_input.read(cx).text().trim().to_owned();
                    this.send(UiAction::ModrinthSearch { query, seq });
                }
            });
        })
        .detach();
    }

    fn load_settings(&mut self, settings: SettingsState, cx: &mut Context<Self>) {
        self.width_input
            .update(cx, |i, cx| i.set_text(&settings.game.width, cx));
        self.height_input
            .update(cx, |i, cx| i.set_text(&settings.game.height, cx));
        self.jvm_input
            .update(cx, |i, cx| i.set_text(&settings.java.jvm_options, cx));
        self.model.settings = settings;
        self.shader_open = false;
        self.request_skins(cx);
    }

    /// Starts the skin download for accounts that have no entry yet.
    fn request_skins(&mut self, cx: &mut Context<Self>) {
        let accounts: Vec<(String, String)> = self
            .model
            .settings
            .accounts
            .iter()
            .map(|a| (a.uuid.clone(), a.display_name.clone()))
            .collect();
        for (uuid, name) in accounts {
            self.request_skin(uuid, name, cx);
        }
    }

    /// Downloads the skin of one account unless it was requested before.
    /// One fetch feeds both the figure and the head. The UI never waits for
    /// it; it repaints when the images are ready.
    fn request_skin(&mut self, uuid: String, name: String, cx: &mut Context<Self>) {
        let Some(runtime) = super::http::runtime() else {
            return;
        };
        if self.skins.contains_key(&uuid) {
            return;
        }
        self.skins.insert(uuid.clone(), None);
        let key = uuid.clone();
        let job = runtime.spawn(async move {
            // Debug-only: delay the skin so the landing dissolve can be filmed.
            #[cfg(debug_assertions)]
            if let Some(ms) = std::env::var("CGNML_UI_SKIN_DELAY_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
            {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            }
            let raw = cgnml_core::skin::fetch(&uuid, &name).await?;
            let figure = cgnml_core::skin::render_front_png(&raw, assets::SKIN_SCALE)?;
            let head = cgnml_core::skin::render_head_png(&raw, assets::HEAD_SCALE)?;
            Ok::<_, cgnml_core::skin::SkinError>((figure, head))
        });
        cx.spawn(async move |this, cx| {
            let renderer = cx.update(|cx| cx.svg_renderer());
            let images = match job.await {
                Ok(Ok((figure, head))) => Image::from_bytes(gpui::ImageFormat::Png, head)
                    .to_image_data(renderer)
                    .ok()
                    .map(|head| SkinImages {
                        figure: Arc::new(Image::from_bytes(gpui::ImageFormat::Png, figure)),
                        head,
                    }),
                Ok(Err(err)) => {
                    tracing::warn!("skin of {key} unavailable: {err}");
                    None
                }
                Err(_) => None,
            };
            if images.is_some() {
                let _ = this.update(cx, |this, cx| {
                    this.skins.insert(key, images);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Current settings including the text fields.
    pub(super) fn collect_settings(&self, cx: &App) -> SettingsState {
        let mut settings = self.model.settings.clone();
        settings.game.width = self.width_input.read(cx).text().trim().to_owned();
        settings.game.height = self.height_input.read(cx).text().trim().to_owned();
        settings.java.jvm_options = self.jvm_input.read(cx).text().trim().to_owned();
        settings
    }

    /// "Done" is enabled while every validated field is valid.
    pub(super) fn settings_valid(&self, cx: &App) -> bool {
        self.width_input.read(cx).is_valid() && self.height_input.read(cx).is_valid()
    }

    pub(super) fn set_view(&mut self, view: View) {
        if self.model.view == view && self.fade.is_none() {
            return;
        }
        let from = self.displayed_view();
        motion::clear_hover();
        self.model.view = view;
        self.fade = Some(ViewFade {
            from,
            to: view,
            start: Instant::now(),
        });
        self.shader_open = false;
    }

    /// The view currently on screen (None while fading from nothing).
    fn displayed_view(&self) -> Option<View> {
        match &self.fade {
            None => Some(self.model.view),
            Some(f) => {
                let e = f.start.elapsed();
                let half = if f.cross() { VIEW_IN / 2 } else { VIEW_OUT };
                if f.from.is_none() || e >= half {
                    Some(f.to)
                } else {
                    f.from
                }
            }
        }
    }

    pub(super) fn open_overlay(&mut self, overlay: Overlay) {
        motion::clear_hover();
        self.closing = None;
        self.model.overlay = Some(overlay);
        self.overlay_at = Some(Instant::now());
        self.shader_open = false;
    }

    pub(super) fn close_overlay(&mut self) {
        motion::clear_hover();
        if let Some(overlay) = self.model.overlay.take() {
            self.closing = Some((overlay, Instant::now()));
        }
        self.overlay_at = None;
    }

    pub(super) fn open_server_select(&mut self) {
        let highlighted = self.model.landing.selected_server.clone();
        self.open_overlay(Overlay::ServerSelect { highlighted });
    }

    /// "Выбрать" in the server select overlay.
    pub(super) fn confirm_server(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::ServerSelect { highlighted }) = self.model.overlay.clone() else {
            return;
        };
        self.close_overlay();
        let Some(id) = highlighted else { return };
        if self.model.view == View::Settings {
            let settings = self.collect_settings(cx);
            self.send(UiAction::SaveSettings(Box::new(settings)));
        }
        self.model.landing.selected_server = Some(id.clone());
        self.send(UiAction::SelectServer(id));
        cx.notify();
    }

    /// A button of the generic dialog.
    pub(super) fn dialog_press(&mut self, button: DialogButton, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(spec)) = self.model.overlay.clone() else {
            return;
        };
        // The version gate stays on screen: Dismiss quits, Acknowledge is
        // handled by the backend (update or download page).
        if spec.kind == DialogKind::VersionGate {
            match button {
                DialogButton::Dismiss => cx.quit(),
                DialogButton::Acknowledge => self.send(UiAction::Dialog {
                    kind: spec.kind,
                    button,
                }),
            }
            return;
        }
        self.close_overlay();
        match (&spec.kind, button) {
            (DialogKind::FatalStartup, DialogButton::Acknowledge) => cx.quit(),
            (DialogKind::LogoutLastAccount { uuid }, DialogButton::Acknowledge) => {
                self.send(UiAction::Logout(uuid.clone()))
            }
            (DialogKind::LogoutLastAccount { .. }, DialogButton::Dismiss) => {}
            (kind, button) => self.send(UiAction::Dialog {
                kind: kind.clone(),
                button,
            }),
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "tab" {
            if event.keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        let Some(overlay) = self.model.overlay.clone() else {
            return;
        };
        match (event.keystroke.key.as_str(), overlay) {
            ("enter", Overlay::Dialog(_)) => self.dialog_press(DialogButton::Acknowledge, cx),
            ("escape", Overlay::Dialog(spec)) if spec.kind == DialogKind::VersionGate => {}
            ("escape", Overlay::Dialog(spec)) => {
                let button = if spec.dismiss.is_some() {
                    DialogButton::Dismiss
                } else {
                    DialogButton::Acknowledge
                };
                self.dialog_press(button, cx)
            }
            ("enter", Overlay::ServerSelect { .. }) => self.confirm_server(cx),
            (key @ ("up" | "down"), Overlay::ServerSelect { highlighted }) => {
                let servers = &self.model.landing.servers;
                if servers.is_empty() {
                    return;
                }
                let current = highlighted
                    .as_deref()
                    .and_then(|id| servers.iter().position(|s| s.id == id));
                let next = match (key, current) {
                    ("up", Some(i)) => i.saturating_sub(1),
                    ("down", Some(i)) => (i + 1).min(servers.len() - 1),
                    ("up", None) => servers.len() - 1,
                    _ => 0,
                };
                let id = servers[next].id.clone();
                self.model.overlay = Some(Overlay::ServerSelect {
                    highlighted: Some(id),
                });
                self.server_scroll.scroll_to_item(next);
                cx.notify();
            }
            ("escape", Overlay::ServerSelect { .. }) => {
                self.close_overlay();
                cx.notify();
            }
            _ => {}
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.slider_drag.is_some() && event.dragging() {
            self.drag_slider(event.position.x, cx);
        }
    }

    fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.slider_drag = None;
    }

    // ----- time-based opacities -----

    /// Opacity and vertical offset (px) of the main view `view` right now,
    /// or None if it is not drawn. Leaving: fade out and drift up a little;
    /// entering: fade in while settling from below.
    fn view_motion(&self, view: View) -> Option<(f32, f32)> {
        // Views are full-bleed panels: a vertical drift would uncover empty
        // strips at the top or bottom, so the transition is a pure fade.
        let slide = 0.0;
        let entering = |e: Duration, total: Duration| {
            let p = motion::ease_out(ratio(e, total));
            (p, slide * (1.0 - p))
        };
        match &self.fade {
            None => (self.model.view == view).then_some((1.0, 0.0)),
            Some(f) => {
                let e = f.start.elapsed();
                if f.cross() {
                    return if f.to == view {
                        Some(entering(e, VIEW_IN))
                    } else {
                        (f.from == Some(view))
                            .then(|| (1.0 - motion::ease_out(ratio(e, VIEW_IN)), 0.0))
                    };
                }
                match f.from {
                    Some(from) if e < VIEW_OUT => (from == view).then(|| {
                        let p = motion::ease_out(ratio(e, VIEW_OUT));
                        (1.0 - p, -slide * 0.5 * p)
                    }),
                    _ => (f.to == view).then(|| entering(e - VIEW_OUT.min(e), VIEW_IN)),
                }
            }
        }
    }

    /// Enter/exit progress of the overlay layer (0 hidden, 1 shown), with
    /// the overlay to draw: the open one, or the one still fading out.
    fn overlay_layer(&self) -> Option<(Overlay, f32)> {
        if let Some(o) = &self.model.overlay {
            let p = self
                .overlay_at
                .map_or(1.0, |t| motion::ease_out(ratio(t.elapsed(), OVERLAY_FADE)));
            return Some((o.clone(), p));
        }
        let (o, t) = self.closing.as_ref()?;
        let left = 1.0 - ratio(t.elapsed(), OVERLAY_FADE);
        (left > 0.0).then(|| (o.clone(), left))
    }

    /// Whether the brand layer should be on screen: during startup and
    /// on the waiting screen.
    fn brand_wanted(&self) -> bool {
        match self.model.phase {
            Phase::Splash => self.ready_at.is_none(),
            Phase::Ready => self.model.view == View::Waiting || self.waiting_for_backdrop(),
        }
    }

    /// After startup the splash stays until the background image has loaded
    /// (at most a moment), so the logo never leaves from a bare window.
    fn waiting_for_backdrop(&self) -> bool {
        self.background.is_some()
            && self.bg_loaded_at.is_none()
            && self.ready_at.is_some_and(|t| t.elapsed() < BACKDROP_WAIT)
    }

    /// Retargets the brand layer when the wanted state changed, continuing
    /// from the current opacity, and returns its opacity.
    fn brand_opacity(&mut self) -> f32 {
        let wanted = self.brand_wanted();
        let now = self.brand.value();
        if wanted != self.brand.shown {
            self.brand = Brand {
                shown: wanted,
                from: now,
                start: Instant::now(),
            };
        }
        self.brand.value()
    }

    /// Opacity of the background image: it fades in once it has loaded
    /// instead of popping in behind the logo.
    fn backdrop_opacity(&mut self, window: &mut Window, cx: &mut App) -> f32 {
        if let (None, Some(path)) = (self.bg_loaded_at, &self.background) {
            let source = gpui::Resource::Path(path.as_path().into());
            if window
                .use_asset::<gpui::ImgResourceLoader>(&source, cx)
                .is_some()
            {
                self.bg_loaded_at = Some(Instant::now());
            }
        }
        self.bg_loaded_at
            .map_or(0.0, |t| motion::ease_out(ratio(t.elapsed(), BRAND_FADE)))
    }

    /// Idle pulse of the logo: only while the waiting screen is shown.
    pub(super) fn pulse(&self, waiting: f32) -> f32 {
        let phase = self.started.elapsed().as_secs_f32() / PULSE_PERIOD.as_secs_f32();
        let wave = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
        1.0 - 0.18 * wave * waiting
    }

    fn frame_alpha(&self) -> f32 {
        self.ready_at
            .map_or(0.0, |t| 0.5 * ratio(t.elapsed(), Duration::from_secs(1)))
    }

    /// Drops finished animations; true if another frame is needed.
    fn tick(&mut self) -> bool {
        let mut animating = false;
        if let Some(f) = &self.fade {
            if f.start.elapsed() >= f.total() {
                self.fade = None;
            } else {
                animating = true;
            }
        }
        if let Some(t) = self.ready_at
            && t.elapsed() < Duration::from_secs(1)
        {
            animating = true;
        }
        if self.waiting_for_backdrop() {
            animating = true;
        }
        if self.brand.start.elapsed() < BRAND_FADE {
            animating = true;
        }
        if self.bg_loaded_at.is_some_and(|t| t.elapsed() < BRAND_FADE) {
            animating = true;
        } else if self.bg_loaded_at.is_some() {
            self.old_background = None;
        }
        // The pulse needs a frame each time, but only while the waiting
        // screen is on screen.
        if self.model.phase == Phase::Ready && self.model.view == View::Waiting {
            animating = true;
        }
        if let Some(t) = self.overlay_at {
            if t.elapsed() >= OVERLAY_FADE {
                self.overlay_at = None;
            } else {
                animating = true;
            }
        }
        if let Some((_, t)) = &self.closing {
            if t.elapsed() >= OVERLAY_FADE {
                self.closing = None;
            } else {
                animating = true;
            }
        }
        animating
    }

    // ----- shared pieces -----

    pub(super) fn logo_img(&self, height: f32) -> gpui::Img {
        img(self.logo.clone())
            .h(px(height))
            .w(px(height))
            .object_fit(ObjectFit::Contain)
    }

    fn frame_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings_dim = motion::animate(
            &ElementId::from("frame-bar"),
            "dim",
            f32::from(u8::from(self.model.view == View::Settings)),
            theme::MOTION_BASE,
        );
        let button = |id: &'static str, kind: Icon, close: bool| {
            let (hover, active) = if close {
                (theme::frame_close_hover(), theme::frame_close_active())
            } else {
                (theme::frame_hover(), theme::frame_active())
            };
            div()
                .id(id)
                .w(px(theme::FRAME_BUTTON_WIDTH))
                .h(px(theme::FRAME_BUTTON_HEIGHT))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_SM))
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(kind, 12., 12., theme::text()))
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(theme::FRAME_BAR_HEIGHT))
            .px(px(theme::SP3))
            .pt(px(theme::FRAME_BAR_PAD_TOP))
            .pb(px(theme::FRAME_BAR_PAD_BOTTOM))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            // Light over the bare background. On the settings page it matches
            // the sidebar: 0.75 over the base dim (0.55) gives the same total
            // opacity as the settings dim and the sidebar fill stacked.
            .bg(theme::black(self.frame_alpha() * (0.5 + settings_dim)))
            .border_b_1()
            .border_color(theme::black(self.frame_alpha() * 0.2))
            .cursor(CursorStyle::Arrow)
            // Windows moves the window itself from this area; elsewhere the
            // mouse-down handler asks the compositor to start the move.
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP2))
                    // The lantern sits 1 px above the row's centre line.
                    .child(div().relative().top(px(-1.)).child(self.logo_img(20.)))
                    .child(
                        div()
                            .text_size(px(theme::TEXT_BODY))
                            .font_weight(theme::WEIGHT_STRONG)
                            .text_color(theme::text_dim())
                            .child(SharedString::from("CraftGame.net")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP1))
                    .child(
                        button("frame-min", Icon::Minimise, false)
                            .window_control_area(WindowControlArea::Min)
                            .on_click(|_, window, _| window.minimize_window()),
                    )
                    .child(
                        button("frame-close", Icon::Close, true)
                            .window_control_area(WindowControlArea::Close)
                            .on_click(cx.listener(|_, _, _, cx| cx.quit())),
                    ),
            )
    }
}

/// True when the window manager draws its own title bar around the window.
///
/// Linux compositors may ignore the request for client decorations: WSLg's
/// Weston forces server-side decoration over xdg-decoration, and X11 without
/// a compositor falls back to a server frame. Drawing our frame bar as well
/// then gives two title bars, so it is left out. Windows and macOS report
/// `Server` for every window and keep the custom bar, so this is Linux only.
fn has_system_frame(window: &Window) -> bool {
    let server = cfg!(target_os = "linux")
        && matches!(window.window_decorations(), gpui::Decorations::Server)
        && std::env::var_os("CGNML_FORCE_FRAME_BAR").is_none();
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| tracing::info!(target: "UI", "System window frame: {server}"));
    server
}

fn ratio(elapsed: Duration, total: Duration) -> f32 {
    (elapsed.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
}

impl Focusable for Launcher {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tick() {
            window.request_animation_frame();
        }
        let system_frame = has_system_frame(window);

        // Without our own frame bar (system title bar) the content takes the
        // whole window; otherwise an empty strip is left where the bar was.
        let bar = if system_frame {
            0.0
        } else {
            theme::FRAME_BAR_HEIGHT
        };
        self.bar = bar;
        let mut main = div()
            .absolute()
            .top(px(bar))
            .left_0()
            .right_0()
            .bottom_0()
            .overflow_hidden();
        if self.model.phase == Phase::Ready {
            for view in [View::LoginOptions, View::Landing, View::Settings] {
                if let Some((opacity, dy)) = self.view_motion(view) {
                    let element = match view {
                        View::LoginOptions => self.render_login_options(cx),
                        View::Waiting => continue,
                        View::Landing => self.render_landing(cx),
                        View::Settings => self.render_settings(window, cx),
                    };
                    main = main.child(
                        div()
                            .absolute()
                            .top(px(dy))
                            .left_0()
                            .size_full()
                            .opacity(opacity)
                            .child(element),
                    );
                }
            }
        }

        let brand_p = self.brand_opacity();
        let waiting_p = if self.model.phase == Phase::Ready {
            self.view_motion(View::Waiting).map_or(0.0, |(o, _)| o)
        } else {
            0.0
        };
        let brand: Option<AnyElement> =
            (brand_p > 0.0).then(|| self.render_brand(brand_p, waiting_p));
        let backdrop = self.backdrop_opacity(window, cx);
        let overlay: Option<AnyElement> = self
            .overlay_layer()
            .map(|(o, p)| self.render_overlay(o, p, cx));

        let root = div()
            .key_context("Launcher")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.shader_open {
                        this.shader_open = false;
                        cx.notify();
                    }
                }),
            )
            .relative()
            .size_full()
            .overflow_hidden()
            .when(self.slider_drag.is_some(), |d| {
                d.cursor(CursorStyle::ResizeLeftRight)
            })
            .bg(theme::window_bg())
            .text_color(gpui::white())
            .font_family(theme::font_family())
            .children(self.old_background.clone().map(|path| {
                img(path)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
            }))
            .children(self.background.clone().map(|path| {
                img(path)
                    .opacity(backdrop)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
            }))
            .child(
                // Dim + vignette: reads as a blurred, quiet backdrop.
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(theme::scrim())
                    .child(div().absolute().size_full().bg(linear_gradient(
                        0.,
                        linear_color_stop(theme::black(0.0), 0.),
                        linear_color_stop(theme::black(0.55), 1.),
                    ))),
            )
            .child(main)
            .children(brand)
            .children(overlay)
            .children((!system_frame).then(|| self.frame_bar(cx)));
        motion::drive(window);
        root
    }
}
