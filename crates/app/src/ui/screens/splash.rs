//! Brand layer: the startup splash and the waiting screen.
//!
//! Logo and dim are children of one element with one opacity, so they enter
//! and leave together. The splash is this layer without the text; the
//! waiting screen adds the text and an idle pulse of the logo.

use gpui::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div, px};

use crate::ui::app::Launcher;
use crate::ui::strings;
use crate::ui::theme;

impl Launcher {
    /// `opacity`: the whole layer; `waiting`: how much of the waiting screen
    /// (text, pulse) is shown. The text keeps its place while hidden, so the
    /// logo does not move between splash and waiting.
    pub(in crate::ui) fn render_brand(&self, opacity: f32, waiting: f32) -> AnyElement {
        div()
            .absolute()
            .top(px(self.bar))
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(theme::SP6))
            .opacity(opacity)
            .bg(theme::scrim_strong())
            .child(self.logo_img(128.).opacity(self.pulse(waiting)))
            .child(
                div()
                    .opacity(waiting)
                    .text_size(px(theme::TEXT_TITLE))
                    .font_family(theme::font_heading())
                    .font_weight(theme::WEIGHT_STRONG)
                    .text_color(theme::text_dim())
                    .child(SharedString::from(strings::ejs("waiting.waitingText"))),
            )
            .into_any_element()
    }
}
