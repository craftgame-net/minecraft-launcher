//! Landing view.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, CursorStyle, ElementId, IntoElement,
    ParentElement, SharedString, Styled, div, prelude::*, px,
};

use super::server_card;
use crate::ui::app::Launcher;
use crate::ui::backend::UiAction;
use crate::ui::model::*;
use crate::ui::motion::{self, HoverFade};
use crate::ui::widgets::icons::{Icon, icon};
use crate::ui::widgets::{
    ButtonKind, button, button_lg, card, icon_action, icon_button, link_button, progress_bar,
};
use crate::ui::{strings, theme};

const LOGO: f32 = 72.;
/// Head size, 6 px per texel, centred in the logo-sized slot.
const HEAD: f32 = 48.;
/// Space between the head and the name pill (top step but one of the 4/8/12/16/24 scale).
/// Placeholder-to-real head dissolve: slower than MOTION_BASE so it reads.
const HEAD_DISSOLVE: Duration = Duration::from_millis(450);
const MARK_GAP: f32 = theme::SP4;

impl Launcher {
    pub(in crate::ui) fn render_landing(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(self.landing_upper(cx))
            .child(
                div()
                    .absolute()
                    .left(px(theme::PAGE_MARGIN))
                    .right(px(theme::PAGE_MARGIN))
                    .bottom(px(theme::PAGE_MARGIN))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(theme::CONTENT_MAX_WIDTH))
                            .flex()
                            .flex_col()
                            .gap(px(theme::SP2))
                            .children(self.offline_notice(cx))
                            .children(self.update_notice(cx))
                            .child(self.landing_lower(cx)),
                    ),
            )
            .into_any_element()
    }

    /// The head slot above the name: a generic head from the start, the
    /// player's own head dissolving over it once it is ready. It stays
    /// generic when the skin is unavailable.
    fn landing_mark(&self, _cx: &mut Context<Self>) -> gpui::Div {
        let head = self
            .model
            .landing
            .user_uuid
            .as_ref()
            .and_then(|u| self.skins.get(u))
            .and_then(|s| s.as_ref())
            .map(|s| s.head.clone());
        let t = motion::animate(
            &ElementId::from("landing-mark"),
            "head",
            f32::from(u8::from(head.is_some())),
            HEAD_DISSOLVE,
        );
        let mut slot = div().relative().w(px(LOGO)).h(px(LOGO)).flex_none();
        let tile = |image: Arc<gpui::RenderImage>, opacity: f32| {
            div()
                .absolute()
                .top(px((LOGO - HEAD) / 2.))
                .left(px((LOGO - HEAD) / 2.))
                .w(px(HEAD))
                .h(px(HEAD))
                .rounded(px(theme::RADIUS_SM))
                .overflow_hidden()
                .opacity(opacity)
                .child(
                    gpui::img(image)
                        .w(px(HEAD))
                        .h(px(HEAD))
                        .object_fit(gpui::ObjectFit::Fill),
                )
        };
        // The placeholder stays opaque under the fading-in head: two
        // half-transparent layers would dip below both images mid-dissolve.
        if t < 1.0 {
            slot = slot.child(tile(self.placeholder_head.clone(), 1.0));
        }
        if let Some(head) = head.filter(|_| t > 0.0) {
            slot = slot.child(tile(head, t));
        }
        slot
    }

    fn landing_upper(&self, cx: &mut Context<Self>) -> AnyElement {
        let user = self
            .model
            .landing
            .user_name
            .clone()
            .unwrap_or_else(|| strings::js("landing.selectedAccount.noAccountSelected"));

        let logo = div()
            .id("logo")
            .relative()
            .w(px(LOGO))
            .h(px(LOGO))
            .child(self.landing_mark(cx));

        let gear = icon_button("settings-button", Icon::Gear, 40.).on_click(cx.listener(
            |this, _, _, cx| {
                this.set_view(View::Settings);
                this.send(UiAction::OpenSettings);
                cx.notify();
            },
        ));

        let media = |id: &'static str, kind: Icon, url_key: &'static str| {
            let url = strings::ejs(url_key);
            icon_button(id, kind, 40.).on_click(move |_, _, cx| cx.open_url(&url))
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            // The slot is larger than the head: the head sits MARK_GAP above
            // the name, and the page keeps the name where it was.
            .pt(px(theme::SP6 * 2. + (LOGO - HEAD) / 2.))
            .child(logo)
            .child(
                div()
                    .id("user-text")
                    .mt(px(MARK_GAP - (LOGO - HEAD) / 2.))
                    .px(px(theme::SP4))
                    .h(px(28.))
                    .max_w(px(280.))
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_PILL))
                    .bg(theme::surface())
                    .text_size(px(theme::TEXT_BODY))
                    .font_weight(theme::WEIGHT_STRONG)
                    .truncate()
                    .child(SharedString::from(user)),
            )
            .child(
                div()
                    .mt(px(theme::SP6))
                    .flex()
                    .flex_row()
                    .gap(px(theme::SP2))
                    .child(media(
                        "link-website",
                        Icon::Website,
                        "landing.mediaWebsiteURL",
                    ))
                    .child(media(
                        "link-discord",
                        Icon::Discord,
                        "landing.mediaDiscordURL",
                    ))
                    .child(gear),
            )
            .into_any_element()
    }

    fn landing_lower(&self, cx: &mut Context<Self>) -> AnyElement {
        let (busy, body) = match &self.model.landing.launch {
            LaunchState::Idle | LaunchState::Running => (0usize, self.launch_idle(cx)),
            LaunchState::Busy { percent, text } => (1, self.launch_busy(*percent, text)),
        };
        // Play card and progress card cross-fade when the launch state flips.
        div()
            .child(body)
            .with_animation(
                ("launch-state", busy),
                Animation::new(theme::MOTION_BASE).with_easing(crate::ui::motion::ease_out),
                |el, t| el.opacity(t),
            )
            .into_any_element()
    }

    /// One-line notice above the launch card while the auth server cannot
    /// be reached; `None` online. The account stays, the game can start.
    fn offline_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.model.landing.offline {
            return None;
        }
        Some(
            div()
                .px(px(theme::SP4))
                .py(px(theme::SP2))
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::surface())
                .child(
                    notice_row(notice_text(strings::OFFLINE.into())).child(
                        icon_action("offline-retry", Icon::Refresh, ButtonKind::Ghost, true, 28.)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(UiAction::CheckConnection);
                                cx.notify();
                            })),
                    ),
                )
                .with_animation(
                    "offline-notice",
                    Animation::new(theme::MOTION_BASE).with_easing(crate::ui::motion::ease_out),
                    |el, t| el.opacity(t),
                )
                .into_any_element(),
        )
    }

    /// One-line update notice above the launch card; `None` when no update
    /// is pending. A state change cross-fades the notice.
    fn update_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = &self.model.update;
        let launch = &self.model.landing.launch;
        let (key, body) = match update {
            UpdateState::None => return None,
            UpdateState::Downloading { version, percent } => {
                let percent = (*percent).min(100);
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SP2))
                    .py(px(theme::SP1))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .justify_between()
                            .child(notice_text(format!(
                                "{} {version}",
                                strings::UPDATE_DOWNLOADING
                            )))
                            .child(
                                div()
                                    .pl(px(theme::SP3))
                                    .text_size(px(theme::TEXT_BODY))
                                    .font_weight(theme::WEIGHT_STRONG)
                                    .child(SharedString::from(format!("{percent}%"))),
                            ),
                    )
                    .child(progress_bar("update-bar", percent, 4.));
                (1usize, body)
            }
            UpdateState::Ready {
                version,
                prerelease,
            } => {
                let mut label = format!("{} {version}", strings::UPDATE_NOTICE);
                if *prerelease {
                    label = format!("{label} \u{b7} {}", strings::UPDATE_PRERELEASE);
                }
                // An install must not interrupt a launch or a running game.
                let blocked = match launch {
                    LaunchState::Idle => None,
                    LaunchState::Running => Some(strings::UPDATE_CLOSE_GAME),
                    LaunchState::Busy { .. } => Some(strings::UPDATE_LAUNCHING),
                };
                let mut install = button(
                    "update-install",
                    blocked.unwrap_or(strings::UPDATE_INSTALL),
                    ButtonKind::Primary,
                    blocked.is_none(),
                )
                .h(px(28.))
                .text_size(px(theme::TEXT_BODY));
                if blocked.is_none() {
                    install = install.on_click(cx.listener(|this, _, _, cx| {
                        this.model.update = UpdateState::Installing;
                        this.send(UiAction::InstallUpdate);
                        cx.notify();
                    }));
                }
                let body = notice_row(notice_text(label))
                    .child(notes_link())
                    .child(install);
                (2, body)
            }
            UpdateState::Installing => (
                3,
                notice_row(notice_text(strings::UPDATE_INSTALLING.into())),
            ),
            UpdateState::Failed => {
                let retry = button(
                    "update-retry",
                    strings::UPDATE_RETRY,
                    ButtonKind::Secondary,
                    true,
                )
                .h(px(28.))
                .text_size(px(theme::TEXT_BODY))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.send(UiAction::RetryUpdate);
                    cx.notify();
                }));
                (
                    4,
                    notice_row(notice_text(strings::UPDATE_FAILED.into())).child(retry),
                )
            }
        };
        Some(
            div()
                .px(px(theme::SP4))
                .py(px(theme::SP2))
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::surface())
                .child(body)
                .with_animation(
                    ("update-notice", key),
                    Animation::new(theme::MOTION_BASE).with_easing(crate::ui::motion::ease_out),
                    |el, t| el.opacity(t),
                )
                .into_any_element(),
        )
    }

    fn launch_idle(&self, cx: &mut Context<Self>) -> AnyElement {
        let landing = &self.model.landing;
        let (label, dot) = match landing.status {
            ServerStatus::Online { online, max } => (
                format!(
                    "{} {online}/{max}",
                    strings::js("landing.serverStatus.players")
                ),
                theme::accent_text(),
            ),
            ServerStatus::Offline => (
                format!(
                    "{} {}",
                    strings::js("landing.serverStatus.server"),
                    strings::js("landing.serverStatus.offline")
                ),
                theme::danger(),
            ),
            ServerStatus::Unknown => (
                format!(
                    "{} {}",
                    strings::ejs("landing.serverStatus"),
                    strings::ejs("landing.serverStatusPlaceholder")
                ),
                theme::text_faint(),
            ),
        };
        let ping_key = match landing.status {
            ServerStatus::Online { .. } => 1usize,
            ServerStatus::Offline => 2,
            ServerStatus::Unknown => 0,
        };
        let running = landing.launch == LaunchState::Running;
        let can_play = landing.selected().is_some() && !running;

        let picker_body: AnyElement = match landing.selected() {
            Some(server) => server_card(server, None),
            None => {
                let text = if landing.servers.is_empty() {
                    strings::js("landing.selectedServer.loading")
                } else {
                    strings::ejs("landing.launchButtonPlaceholder")
                };
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .text_size(px(theme::TEXT_LEAD))
                    .font_weight(theme::WEIGHT_STRONG)
                    .child(SharedString::from(text))
                    .into_any_element()
            }
        };

        // With a single server there is nothing to choose: no chevron, no click.
        let can_switch = landing.servers.len() > 1;
        let picker_id = ElementId::from("server-button");
        let picker = div()
            .id(picker_id.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SP3))
            .p(px(theme::SP3))
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::field())
            .child(picker_body)
            .when(can_switch, |d| {
                d.cursor(CursorStyle::PointingHand)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(crate::ui::widgets::ring()))
                    .fade_bg(&picker_id, theme::field(), theme::field_hover())
                    .active(|s| s.bg(theme::pressed_overlay()))
                    .child(icon(Icon::Chevron, 16., 16., theme::text_dim()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_server_select();
                        cx.notify();
                    }))
            });

        let status = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SP2))
            .px(px(theme::SP3))
            .text_size(px(theme::TEXT_CAPTION))
            .line_height(px(16.))
            .text_color(theme::text_dim())
            .child(status_dot(dot, ping_key))
            .child(div().truncate().child(SharedString::from(label)));

        let mut play = button_lg(
            "play",
            strings::ejs(if running {
                "landing.launchButtonRunning"
            } else {
                "landing.launchButton"
            }),
            ButtonKind::Primary,
            can_play,
        )
        .w_full();
        if can_play {
            play = play.on_click(cx.listener(|this, _, _, cx| {
                if this.model.landing.launch != LaunchState::Idle {
                    return;
                }
                this.model.landing.launch = LaunchState::Busy {
                    percent: 0,
                    text: strings::js("landing.launch.pleaseWait"),
                };
                this.send(UiAction::Launch);
                cx.notify();
            }));
        }

        card()
            .gap(px(theme::SP3))
            .child(picker)
            .child(status)
            .child(play)
            .into_any_element()
    }

    fn launch_busy(&self, percent: u8, text: &str) -> AnyElement {
        let percent = percent.min(100);
        card()
            .gap(px(theme::SP3))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(theme::TEXT_BODY))
                            .text_color(theme::text_dim())
                            .child(SharedString::from(text.to_owned())),
                    )
                    .child(
                        div()
                            .pl(px(theme::SP3))
                            .text_size(px(theme::TEXT_TITLE))
                            .font_weight(theme::WEIGHT_BOLD)
                            .child(SharedString::from(format!("{percent}%"))),
                    ),
            )
            .child(progress_bar("launch-bar", percent, 8.))
            .into_any_element()
    }
}

/// Row of the update notice: text on the left, actions on the right.
fn notice_row(text: gpui::Div) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SP2))
        .child(text)
}

fn notice_text(text: String) -> gpui::Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .truncate()
        .text_size(px(theme::TEXT_BODY))
        .font_weight(theme::WEIGHT_STRONG)
        .child(SharedString::from(text))
}

/// Opens the release list in the browser.
fn notes_link() -> impl IntoElement {
    link_button("update-notes", strings::UPDATE_NOTES).on_click(|_, _, cx| {
        cx.open_url(cgnml_core::endpoints::RELEASES);
    })
}

/// Status dot. When the status changes (or the page opens) a halo expands
/// from it once and fades; nothing animates afterwards.
fn status_dot(color: gpui::Hsla, key: usize) -> AnyElement {
    div()
        .relative()
        .w(px(8.))
        .h(px(8.))
        .flex_none()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(8.))
                .h(px(8.))
                .rounded(px(theme::RADIUS_PILL))
                .bg(color)
                .with_animation(
                    ("status-ping", key),
                    Animation::new(Duration::from_millis(1100))
                        .with_easing(crate::ui::motion::ease_out),
                    move |el, t| {
                        let size = 8.0 + 14.0 * t;
                        el.w(px(size))
                            .h(px(size))
                            .left(px(-(size - 8.0) / 2.0))
                            .top(px(-(size - 8.0) / 2.0))
                            .opacity(0.45 * (1.0 - t))
                    },
                ),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(8.))
                .h(px(8.))
                .rounded(px(theme::RADIUS_PILL))
                .bg(color),
        )
        .into_any_element()
}
