//! Dialogs and server select.

use gpui::{
    AnyElement, Context, CursorStyle, ElementId, IntoElement, ParentElement, SharedString, Styled,
    div, prelude::*, px,
};

use super::server_card;
use crate::ui::app::Launcher;
use crate::ui::model::*;
use crate::ui::motion::{self, HoverFade};
use crate::ui::widgets::icons::{Icon, icon};
use crate::ui::widgets::{ButtonKind, button};
use crate::ui::{richtext, strings, theme};

impl Launcher {
    pub(in crate::ui) fn render_overlay(
        &self,
        overlay: Overlay,
        shown: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (dim, content) = match overlay {
            Overlay::Dialog(spec) => (spec.dim, self.render_dialog(spec, cx)),
            Overlay::ServerSelect { highlighted } => {
                (true, self.render_server_select(highlighted, cx))
            }
        };
        // `shown` runs 0 to 1 on enter and 1 to 0 on exit. The backdrop fades
        // with it; the content also settles up from a few px below.
        div()
            .id("overlay")
            .absolute()
            .top(px(self.bar))
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .when(dim, |d| d.bg(theme::scrim_strong().opacity(shown)))
            .occlude()
            .child(
                div()
                    .relative()
                    .top(px(theme::MOTION_SLIDE * (1.0 - shown)))
                    .opacity(shown)
                    .child(content),
            )
            .into_any_element()
    }

    fn render_dialog(&self, spec: DialogSpec, cx: &mut Context<Self>) -> AnyElement {
        let title = richtext::parse(&spec.title);
        let desc = richtext::parse(&spec.description);
        let mut actions = div().flex().flex_col().gap(px(theme::SP2)).child(
            button(
                "dialog-ack",
                SharedString::from(spec.acknowledge.clone()),
                ButtonKind::Primary,
                true,
            )
            .w_full()
            .on_click(
                cx.listener(|this, _, _, cx| this.dialog_press(DialogButton::Acknowledge, cx)),
            ),
        );
        if let Some(dismiss) = spec.dismiss.clone().filter(|d| !d.is_empty()) {
            actions = actions.child(
                button(
                    "dialog-dismiss",
                    SharedString::from(dismiss),
                    ButtonKind::Ghost,
                    true,
                )
                .w_full()
                .on_click(
                    cx.listener(|this, _, _, cx| this.dialog_press(DialogButton::Dismiss, cx)),
                ),
            );
        }
        div()
            .w(px(340.))
            .p(px(theme::SP6))
            .flex()
            .flex_col()
            .gap(px(theme::SP4))
            .rounded(px(theme::RADIUS_LG))
            .bg(theme::surface_modal())
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(8.), theme::black(0.5)).blur_radius(px(32.)),
            ])
            .text_center()
            .child(
                div()
                    .text_size(px(theme::TEXT_TITLE))
                    .font_family(theme::font_heading())
                    .font_weight(theme::WEIGHT_BOLD)
                    .child(richtext::render("dialog-title", &title)),
            )
            .child(
                div()
                    .text_size(px(theme::TEXT_BODY))
                    .line_height(px(20.))
                    .text_color(theme::text_dim())
                    .child(richtext::render("dialog-desc", &desc)),
            )
            .child(actions)
            .into_any_element()
    }

    fn render_server_select(
        &self,
        highlighted: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut list = div()
            .id("server-list")
            .flex()
            .flex_col()
            .gap(px(theme::SP2))
            .max_h(px(380.))
            .overflow_y_scroll()
            .track_scroll(&self.server_scroll);
        let current = self.model.landing.selected_server.as_deref();
        for server in &self.model.landing.servers {
            let selected = highlighted.as_deref() == Some(server.id.as_str());
            let id = server.id.clone();
            let row_id = ElementId::from(SharedString::from(format!("server-{}", server.id)));
            let sel = motion::animate(
                &row_id,
                "sel",
                f32::from(u8::from(selected)),
                theme::MOTION_BASE,
            );
            let h = if selected {
                0.0
            } else {
                motion::hover_amount(&row_id)
            };
            let bg = motion::mix(
                motion::mix(theme::field(), theme::field_hover(), h),
                theme::accent_wash(),
                sel,
            );
            let status = (current == Some(server.id.as_str())).then_some(self.model.landing.status);
            list = list.child(
                div()
                    .id(row_id.clone())
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(theme::SP3))
                    .p(px(theme::SP3))
                    .rounded(px(theme::RADIUS_MD))
                    .border_1()
                    .border_color(motion::mix(gpui::transparent_black(), theme::accent(), sel))
                    .bg(bg)
                    .cursor(CursorStyle::PointingHand)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(crate::ui::widgets::ring()))
                    .track_hover(&row_id)
                    .child(server_card(server, status))
                    .child(
                        div()
                            .w(px(20.))
                            .h(px(20.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(theme::RADIUS_PILL))
                            .bg(theme::accent().opacity(sel))
                            .border_1()
                            .border_color(motion::mix(theme::white(0.22), theme::accent(), sel))
                            .child(icon(Icon::Check, 12., 12., gpui::white().opacity(sel))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Overlay::ServerSelect { highlighted }) = &mut this.model.overlay
                        {
                            *highlighted = Some(id.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .w(px(theme::CONTENT_MAX_WIDTH - theme::SP6))
            .p(px(theme::SP6))
            .flex()
            .flex_col()
            .gap(px(theme::SP4))
            .rounded(px(theme::RADIUS_LG))
            .bg(theme::surface_modal())
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(8.), theme::black(0.5)).blur_radius(px(32.)),
            ])
            .child(
                div()
                    .text_size(px(theme::TEXT_TITLE))
                    .font_family(theme::font_heading())
                    .font_weight(theme::WEIGHT_BOLD)
                    .child(SharedString::from(strings::ejs(
                        "overlay.serverSelectHeader",
                    ))),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(theme::SP2))
                    .child(
                        button(
                            "server-cancel",
                            SharedString::from(strings::ejs("overlay.serverSelectCancel")),
                            ButtonKind::Ghost,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_overlay();
                            cx.notify();
                        })),
                    )
                    .child({
                        let can_confirm = highlighted.is_some();
                        let confirm = button(
                            "server-confirm",
                            SharedString::from(strings::ejs("overlay.serverSelectConfirm")),
                            ButtonKind::Primary,
                            can_confirm,
                        );
                        if can_confirm {
                            confirm.on_click(cx.listener(|this, _, _, cx| this.confirm_server(cx)))
                        } else {
                            confirm
                        }
                    }),
            )
            .into_any_element()
    }
}
