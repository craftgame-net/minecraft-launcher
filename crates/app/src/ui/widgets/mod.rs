//! Reusable controls. Every interactive control has hover, pressed, disabled
//! (where it can be disabled) and keyboard focus states.

pub mod icons;
pub mod input;
pub mod slider;

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, AnyView, App, BoxShadow, Context, CursorStyle, ElementId,
    Hsla, IntoElement, Render, SharedString, Stateful, Window, div, prelude::*, px,
};

use super::motion::{self, HoverFade};
use super::theme;
use icons::{Icon, icon};

/// Keyboard focus ring: a crisp 2 px outline outside the element.
pub fn ring() -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.), px(0.), theme::focus_ring()).spread_radius(px(2.))]
}

/// Large translucent card. Add content and padding overrides.
pub fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .p(px(theme::SP4))
        .bg(theme::surface())
        .rounded(px(theme::RADIUS_LG))
}

/// Small heading above a card.
pub fn section_label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .mb(px(theme::SP2))
        .px(px(theme::SP1))
        .text_size(px(theme::TEXT_CAPTION))
        .font_weight(theme::WEIGHT_STRONG)
        .text_color(theme::text_dim())
        .child(text.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one call to action on a screen.
    Primary,
    /// Neutral filled button.
    Secondary,
    /// Text only, fills on hover.
    Ghost,
    /// Destructive action.
    Danger,
}

/// Shared look of all filled buttons; returns the element (no content yet)
/// and the current content colour.
fn button_core(
    id: impl Into<ElementId>,
    kind: ButtonKind,
    enabled: bool,
    height: f32,
) -> (Stateful<gpui::Div>, Hsla) {
    let id: ElementId = id.into();
    // (disabled bg, enabled bg, hover bg, pressed bg, enabled text)
    let (off_bg, on_bg, hover_bg, pressed_bg, on_text) = match kind {
        ButtonKind::Primary => (
            theme::white(0.06),
            theme::accent(),
            theme::accent_hover(),
            theme::accent_pressed(),
            gpui::white(),
        ),
        ButtonKind::Secondary => (
            theme::white(0.06),
            theme::field(),
            theme::field_hover(),
            theme::pressed_overlay(),
            theme::text(),
        ),
        ButtonKind::Ghost => (
            gpui::transparent_black(),
            gpui::transparent_black(),
            theme::hover_overlay(),
            theme::pressed_overlay(),
            theme::text(),
        ),
        ButtonKind::Danger => (
            gpui::transparent_black(),
            theme::danger_wash(),
            theme::danger().opacity(0.26),
            theme::danger().opacity(0.36),
            theme::danger(),
        ),
    };
    let en = motion::animate(
        &id,
        "enabled",
        f32::from(u8::from(enabled)),
        theme::MOTION_BASE,
    );
    let base = div()
        .id(id.clone())
        .h(px(height))
        .px(px(theme::SP4))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_MD))
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(18.))
        .font_weight(theme::WEIGHT_STRONG)
        .whitespace_nowrap();
    let color = motion::mix(theme::text_disabled(), on_text, en);
    let base = base.text_color(color);
    if !enabled {
        motion::set_hovered(&id, false);
        return (
            base.bg(motion::mix(off_bg, on_bg, en))
                .cursor(CursorStyle::OperationNotAllowed),
            color,
        );
    }
    (
        base.cursor(CursorStyle::PointingHand)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(ring()))
            .fade_bg(&id, motion::mix(off_bg, on_bg, en), hover_bg)
            .active(move |s| s.bg(pressed_bg)),
        color,
    )
}

fn button_base(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    height: f32,
) -> Stateful<gpui::Div> {
    button_core(id, kind, enabled, height).0.child(label.into())
}

/// Filled square action button with a vector icon instead of a label (same
/// states and motion as [`button`]). `size` is both width and height; keep
/// it at least 36 px. Add `.on_click(..)` only when enabled.
pub fn icon_action(
    id: impl Into<ElementId>,
    glyph: Icon,
    kind: ButtonKind,
    enabled: bool,
    size: f32,
) -> Stateful<gpui::Div> {
    let (base, color) = button_core(id, kind, enabled, size);
    base.w(px(size))
        .px(px(0.))
        .child(icon(glyph, 18., 18., color))
}

/// Standard button with a leading vector icon before the label.
pub fn button_with_icon(
    id: impl Into<ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
) -> Stateful<gpui::Div> {
    let (base, color) = button_core(id, kind, enabled, theme::CONTROL_HEIGHT);
    base.gap(px(theme::SP2))
        .child(icon(glyph, 16., 16., color))
        .child(label.into())
}

/// Standard 36 px button. Add `.on_click(..)` (only when enabled).
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
) -> Stateful<gpui::Div> {
    button_base(id, label, kind, enabled, theme::CONTROL_HEIGHT)
}

/// Large 48 px button for the main call to action.
pub fn button_lg(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
) -> Stateful<gpui::Div> {
    button_base(id, label, kind, enabled, theme::CONTROL_HEIGHT_LG)
        .text_size(px(theme::TEXT_LEAD))
        .line_height(px(20.))
}

/// Square icon-only button.
pub fn icon_button(id: impl Into<ElementId>, kind: Icon, size: f32) -> Stateful<gpui::Div> {
    let id: ElementId = id.into();
    div()
        .id(id.clone())
        .w(px(size))
        .h(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_MD))
        .cursor(CursorStyle::PointingHand)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(ring()))
        .fade_bg(&id, theme::surface(), theme::hex(0x1c1c1b).opacity(0.85))
        .active(|s| s.bg(theme::black(0.9)))
        .child(icon(kind, 20., 20., theme::text()))
}

/// Small text link (dialog dismiss, about links).
pub fn link_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<gpui::Div> {
    let id: ElementId = id.into();
    let h = motion::hover_amount(&id);
    div()
        .id(id.clone())
        .px(px(theme::SP2))
        .py(px(theme::SP1))
        .rounded(px(theme::RADIUS_SM))
        .text_size(px(theme::TEXT_CAPTION))
        .font_weight(theme::WEIGHT_STRONG)
        .text_color(motion::mix(theme::text_dim(), theme::text(), h))
        .cursor(CursorStyle::PointingHand)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.shadow(ring()))
        .fade_bg(&id, gpui::transparent_black(), theme::hover_overlay())
        .active(|s| s.text_color(theme::text_dim()).bg(theme::pressed_overlay()))
        .child(label.into())
}

/// Toggle switch. Add `.on_click(..)` unless `locked`. The thumb slides and
/// the track colour fades when `on` changes.
pub fn toggle(id: impl Into<ElementId>, on: bool, locked: bool) -> Stateful<gpui::Div> {
    let id: ElementId = id.into();
    let t = motion::animate(&id, "on", f32::from(u8::from(on)), theme::MOTION_BASE);
    let track = motion::mix(theme::white(0.18), theme::accent(), t);
    let track_hover = motion::mix(theme::white(0.26), theme::accent_hover(), t);
    let el = div()
        .id(id.clone())
        .relative()
        .w(px(40.))
        .h(px(22.))
        .flex_none()
        .rounded(px(theme::RADIUS_PILL));
    let el = if locked {
        motion::set_hovered(&id, false);
        el.bg(track)
            .opacity(0.45)
            .cursor(CursorStyle::OperationNotAllowed)
    } else {
        el.cursor(CursorStyle::PointingHand)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(ring()))
            .fade_bg(&id, track, track_hover)
            .active(move |s| {
                s.bg(if on {
                    theme::accent_pressed()
                } else {
                    theme::white(0.14)
                })
            })
    };
    el.child(
        div()
            .absolute()
            .top(px(3.))
            .left(px(3. + 18. * t))
            .w(px(16.))
            .h(px(16.))
            .rounded(px(theme::RADIUS_PILL))
            .bg(gpui::white())
            .shadow(vec![
                BoxShadow::new(px(0.), px(1.), theme::black(0.45)).blur_radius(px(2.)),
            ]),
    )
}

/// Plain text tooltip view.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(theme::SP2))
            .py(px(theme::SP1))
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::surface_modal())
            .text_size(px(theme::TEXT_CAPTION))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

/// Tooltip builder for `.tooltip(..)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text: SharedString = text.into();
    move |_window, cx| cx.new(|_| Tip(text.clone())).into()
}

/// Progress track with a smoothly moving fill. At 0 % the amount is not
/// known yet, so a shimmer sweeps along the track instead (only while it is
/// on screen; a determinate bar costs no frames once the fill settles).
pub fn progress_bar(id: &'static str, percent: u8, height: f32) -> AnyElement {
    let eid = ElementId::from(id);
    let shown = motion::chase(
        &eid,
        "fill",
        f32::from(percent.min(100)),
        Duration::from_millis(100),
    );
    let track = div()
        .relative()
        .w_full()
        .h(px(height))
        .overflow_hidden()
        .rounded(px(theme::RADIUS_PROGRESS))
        .bg(theme::white(0.12));
    if percent == 0 && shown < 1.0 {
        return track
            .child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(gpui::relative(0.3))
                    .rounded(px(theme::RADIUS_PROGRESS))
                    .bg(theme::accent())
                    .with_animation(
                        (id, 1usize),
                        Animation::new(Duration::from_millis(2000))
                            .repeat()
                            .with_max_fps(30.0),
                        // The segment stays inside the track and swings back
                        // and forth: sliding out would clip it square at the
                        // track ends instead of keeping its round caps.
                        |el, t| {
                            let swing = if t < 0.5 { 2.0 * t } else { 2.0 * (1.0 - t) };
                            el.left(gpui::relative(0.7 * motion::ease_in_out(swing)))
                        },
                    ),
            )
            .into_any_element();
    }
    track
        .child(
            div()
                .h_full()
                .w(gpui::relative(shown / 100.))
                // A tiny amount still shows as a round dot.
                .min_w(px(height))
                .rounded(px(theme::RADIUS_PROGRESS))
                .bg(theme::accent()),
        )
        .into_any_element()
}
