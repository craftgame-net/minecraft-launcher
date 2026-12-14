//! Range slider. The drag logic lives in the root view, which
//! owns the bounds cell and receives window-wide mouse events.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, ElementId, Hsla, Pixels, Stateful, canvas, div, prelude::*, px, relative};

use crate::ui::theme;

const THUMB: f32 = 16.0;

pub type BoundsCell = Rc<Cell<Bounds<Pixels>>>;

pub fn new_bounds_cell() -> BoundsCell {
    Rc::new(Cell::new(Bounds::default()))
}

/// Bar colour by value against total RAM (warn >= total/4, danger >= total/2).
pub fn bar_color(value: f32, total_gb: f32) -> Hsla {
    if total_gb > 0.0 && value >= total_gb / 2.0 {
        theme::slider_danger()
    } else if total_gb > 0.0 && value >= total_gb / 4.0 {
        theme::slider_warn()
    } else {
        theme::slider_ok()
    }
}

/// Snaps `value` to the `step` grid inside `[min, max]`.
pub fn snap(value: f32, min: f32, max: f32, step: f32) -> f32 {
    let steps = ((value - min) / step).round();
    (min + steps * step).clamp(min, max.max(min))
}

/// Value under pointer x inside the track bounds.
pub fn value_at(x: Pixels, bounds: Bounds<Pixels>, min: f32, max: f32, step: f32) -> f32 {
    let width = f32::from(bounds.size.width).max(1.0);
    let frac = ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0);
    snap(min + frac * (max - min), min, max, step)
}

/// Track with bar and thumb. Mouse handlers are added by the caller.
///
/// The measured bounds (the drag range) are inset by the thumb radius so the
/// thumb never leaves the element.
pub fn slider(
    id: impl Into<ElementId>,
    value: f32,
    min: f32,
    max: f32,
    color: Hsla,
    cell: &BoundsCell,
) -> Stateful<gpui::Div> {
    let frac = if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cell = cell.clone();
    let inset = px(THUMB / 2.);
    div()
        .id(id)
        .group("slider")
        .relative()
        .w_full()
        .h(px(24.))
        .cursor(gpui::CursorStyle::ResizeLeftRight)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(inset)
                .right(inset)
                .child(
                    canvas(
                        move |bounds, _window, _cx| cell.set(bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(9.))
                        .left_0()
                        .right_0()
                        .h(px(6.))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(theme::white(0.14))
                        .child(
                            div()
                                .h_full()
                                .w(relative(frac))
                                .rounded(px(theme::RADIUS_PILL))
                                .bg(color),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .left(relative(frac))
                        .ml(px(-THUMB / 2.))
                        .w(px(THUMB))
                        .h(px(THUMB))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(gpui::white())
                        .shadow(vec![
                            gpui::BoxShadow::new(px(0.), px(1.), theme::black(0.5))
                                .blur_radius(px(3.)),
                        ])
                        .group_hover("slider", |s| s.shadow(super::ring())),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping() {
        assert_eq!(snap(3.2, 2.0, 8.0, 0.5), 3.0);
        assert_eq!(snap(3.3, 2.0, 8.0, 0.5), 3.5);
        assert_eq!(snap(99.0, 2.0, 8.0, 0.5), 8.0);
        assert_eq!(snap(-1.0, 2.0, 8.0, 0.5), 2.0);
    }

    #[test]
    fn colors() {
        assert_eq!(bar_color(2.0, 16.0), theme::slider_ok());
        assert_eq!(bar_color(4.0, 16.0), theme::slider_warn());
        assert_eq!(bar_color(8.0, 16.0), theme::slider_danger());
    }
}
