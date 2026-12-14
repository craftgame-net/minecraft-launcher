//! Login options and waiting views.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};

use crate::ui::app::Launcher;
use crate::ui::backend::UiAction;
use crate::ui::model::View;
use crate::ui::strings;
use crate::ui::theme;
use crate::ui::widgets::{ButtonKind, button_lg, card};

impl Launcher {
    pub(in crate::ui) fn render_login_options(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px(px(theme::PAGE_MARGIN))
            .bg(theme::scrim_strong())
            .child(
                card()
                    .w_full()
                    .max_w(px(theme::CONTENT_MAX_WIDTH))
                    .items_center()
                    .p(px(theme::SP6))
                    .gap(px(theme::SP6))
                    .child(self.logo_img(96.))
                    .child(
                        div()
                            .text_size(px(theme::TEXT_TITLE))
                            .font_family(theme::font_heading())
                            .font_weight(theme::WEIGHT_BOLD)
                            .text_center()
                            .child(SharedString::from(strings::ejs(
                                "loginOptions.loginOptionsTitle",
                            ))),
                    )
                    .child(
                        button_lg(
                            "login-website",
                            strings::ejs("loginOptions.loginWithWebsite"),
                            ButtonKind::Primary,
                            true,
                        )
                        .w_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.open_url(cgnml_core::endpoints::WEBSITE_AUTH);
                            this.set_view(View::Waiting);
                            this.send(UiAction::LoginWithWebsite);
                            cx.notify();
                        })),
                    ),
            )
            .into_any_element()
    }
}
