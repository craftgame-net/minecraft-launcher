//! One file per screen. Each adds `render_*` methods to [`super::app::Launcher`].

mod landing;
mod login;
mod overlay;
mod settings;
mod splash;

use gpui::{
    AnyElement, IntoElement, ParentElement, SharedString, Styled, div, img, prelude::*, px,
};

use super::model::{ServerInfo, ServerStatus};
use super::theme;
use super::widgets::icons::{Icon, icon};
use super::widgets::tip;
use super::{richtext, strings};

/// Server listing content shared by the server select list, the landing
/// server picker and the selected-server card of the Mods and Java tabs:
/// 48 px icon, then name, one-line description and badges. Truncates, never
/// overflows its parent.
pub(super) fn server_card(server: &ServerInfo, status: Option<ServerStatus>) -> AnyElement {
    let mut badges = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SP2))
        .child(
            div()
                .px(px(theme::SP2))
                .h(px(18.))
                .flex()
                .items_center()
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::accent_wash())
                .text_size(px(theme::TEXT_CAPTION))
                .font_weight(theme::WEIGHT_STRONG)
                .text_color(theme::accent_text())
                .child(SharedString::from(server.minecraft_version.clone())),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(theme::text_faint())
                .child(SharedString::from(server.version.clone())),
        );
    if let Some(chip) = status.and_then(status_chip) {
        badges = badges.child(chip);
    }
    if server.main_server {
        badges = badges.child(
            div()
                .id(SharedString::from(format!("star-{}", server.id)))
                .tooltip(tip(strings::js("settings.serverListing.mainServer")))
                .child(icon(Icon::Star, 12., 12., theme::accent_text())),
        );
    }

    let icon_box = remote_icon(
        48.,
        theme::SP1,
        theme::TEXT_TITLE,
        &server.name,
        server.icon_url.as_deref(),
    );

    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap(px(theme::SP3))
        .child(icon_box)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(theme::TEXT_LEAD))
                        .line_height(px(20.))
                        .font_weight(theme::WEIGHT_STRONG)
                        .child(SharedString::from(server.name.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(theme::TEXT_CAPTION))
                        .line_height(px(16.))
                        .text_color(theme::text_dim())
                        .child(SharedString::from(richtext::strip(&server.description))),
                )
                .child(div().mt(px(theme::SP2)).child(badges)),
        )
        .into_any_element()
}

/// Square rounded tile with a remote image over an initial-letter fallback.
/// The letter shows while the image loads (under a pulse) and when it fails
/// or is missing, so rows with and without images stay aligned.
///
/// `pad` is the inner margin between the tile edge and the picture.
pub(super) fn remote_icon(
    size: f32,
    pad: f32,
    text_size: f32,
    name: &str,
    url: Option<&str>,
) -> AnyElement {
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let letter = move || {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(text_size))
            .font_weight(theme::WEIGHT_BOLD)
            .text_color(theme::text_dim())
            .child(SharedString::from(initial.clone()))
            .into_any_element()
    };
    let tile = div()
        .w(px(size))
        .h(px(size))
        .flex_none()
        .p(px(pad))
        .overflow_hidden()
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::white(0.08));
    // The letter exists only without an image or after a failed load, so it
    // never shows through a translucent (loading or fading) picture.
    match url {
        Some(url) => tile
            .child(
                img(SharedString::from(url.to_owned()))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain)
                    .with_loading(skeleton)
                    .with_fallback(letter),
            )
            .into_any_element(),
        None => tile.child(letter()).into_any_element(),
    }
}

/// 40 px logo of a Modrinth mod.
pub(super) fn mod_icon(title: &str, url: Option<&str>) -> AnyElement {
    remote_icon(40., 0., theme::TEXT_LEAD, title, url)
}

/// Small status dot with the player count (or "offline"). `None` while the
/// state is not known.
fn status_chip(status: ServerStatus) -> Option<AnyElement> {
    let (color, text) = match status {
        ServerStatus::Online { online, max } => (theme::accent_text(), format!("{online}/{max}")),
        ServerStatus::Offline => (theme::danger(), strings::js("landing.serverStatus.offline")),
        ServerStatus::Unknown => return None,
    };
    Some(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SP1 + 2.))
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .flex_none()
                    .rounded(px(theme::RADIUS_PILL))
                    .bg(color),
            )
            .child(
                div()
                    .text_size(px(theme::TEXT_CAPTION))
                    .text_color(theme::text_dim())
                    .whitespace_nowrap()
                    .child(SharedString::from(text)),
            )
            .into_any_element(),
    )
}

/// Placeholder shown while an image loads: a soft pulse that ends with the load.
pub(super) fn skeleton() -> AnyElement {
    use gpui::{Animation, AnimationExt};
    div()
        .size_full()
        .bg(theme::white(0.10))
        .with_animation(
            "skeleton",
            Animation::new(std::time::Duration::from_millis(1100))
                .repeat()
                .with_easing(gpui::pulsating_between(0.35, 1.0))
                .with_max_fps(24.0),
            |el, t| el.opacity(t),
        )
        .into_any_element()
}
