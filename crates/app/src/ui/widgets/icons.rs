//! Vector icons drawn with GPUI paths (no SVG asset source needed).
//! Coordinates are in a unit square scaled to the element size.

use gpui::Styled;
use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Window, canvas, point, px};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Minimise,
    Close,
    Gear,
    Website,
    Discord,
    Java,
    Folder,
    Star,
    Chevron,
    Plus,
    Check,
    Save,
    Download,
    Refresh,
    Trash,
    Lock,
}

fn at(bounds: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    point(
        bounds.origin.x + bounds.size.width * x,
        bounds.origin.y + bounds.size.height * y,
    )
}

fn circle(cx: f32, cy: f32, r: f32, n: usize) -> Vec<(f32, f32)> {
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

fn stroke(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    color: Hsla,
) {
    let mut b = PathBuilder::stroke(px(width));
    let points: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| at(bounds, x, y)).collect();
    b.add_polygon(&points, closed);
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn fill(window: &mut Window, bounds: Bounds<Pixels>, pts: &[(f32, f32)], color: Hsla) {
    let mut b = PathBuilder::fill();
    let points: Vec<Point<Pixels>> = pts.iter().map(|&(x, y)| at(bounds, x, y)).collect();
    b.add_polygon(&points, true);
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn gear_outline() -> Vec<(f32, f32)> {
    let teeth = 8;
    let mut pts = Vec::new();
    for i in 0..teeth {
        let base = i as f32 / teeth as f32 * std::f32::consts::TAU;
        let step = std::f32::consts::TAU / teeth as f32;
        for (frac, r) in [
            (0.0, 0.34),
            (0.2, 0.34),
            (0.3, 0.48),
            (0.7, 0.48),
            (0.8, 0.34),
        ] {
            let a = base + frac * step;
            pts.push((0.5 + r * a.cos(), 0.5 + r * a.sin()));
        }
    }
    pts
}

/// An icon element of `w` x `h` px.
pub fn icon(kind: Icon, w: f32, h: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _cx| match kind {
            Icon::Minimise => fill(
                window,
                bounds,
                &[(0.08, 0.5), (0.92, 0.5), (0.92, 0.6), (0.08, 0.6)],
                color,
            ),
            Icon::Close => {
                stroke(window, bounds, &[(0.1, 0.1), (0.9, 0.9)], false, 1.3, color);
                stroke(window, bounds, &[(0.9, 0.1), (0.1, 0.9)], false, 1.3, color);
            }
            Icon::Gear => {
                stroke(window, bounds, &gear_outline(), true, 1.5, color);
                stroke(
                    window,
                    bounds,
                    &circle(0.5, 0.5, 0.15, 20),
                    true,
                    1.5,
                    color,
                );
            }
            Icon::Website => {
                stroke(
                    window,
                    bounds,
                    &circle(0.5, 0.5, 0.42, 28),
                    true,
                    1.5,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.08, 0.5), (0.92, 0.5)],
                    false,
                    1.2,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &ellipse(0.5, 0.5, 0.2, 0.42, 20),
                    true,
                    1.2,
                    color,
                );
            }
            Icon::Discord => {
                stroke(
                    window,
                    bounds,
                    &[
                        (0.12, 0.25),
                        (0.35, 0.12),
                        (0.65, 0.12),
                        (0.88, 0.25),
                        (0.95, 0.7),
                        (0.75, 0.85),
                        (0.25, 0.85),
                        (0.05, 0.7),
                    ],
                    true,
                    1.5,
                    color,
                );
                fill(window, bounds, &circle(0.34, 0.52, 0.09, 12), color);
                fill(window, bounds, &circle(0.66, 0.52, 0.09, 12), color);
            }
            Icon::Java => {
                stroke(
                    window,
                    bounds,
                    &[
                        (0.12, 0.45),
                        (0.12, 0.8),
                        (0.3, 0.95),
                        (0.62, 0.95),
                        (0.8, 0.8),
                        (0.8, 0.45),
                    ],
                    true,
                    1.4,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.8, 0.55), (0.95, 0.55), (0.95, 0.75), (0.8, 0.75)],
                    false,
                    1.4,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.35, 0.08), (0.45, 0.2), (0.35, 0.3)],
                    false,
                    1.2,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.57, 0.08), (0.67, 0.2), (0.57, 0.3)],
                    false,
                    1.2,
                    color,
                );
            }
            Icon::Folder => {
                stroke(
                    window,
                    bounds,
                    &[
                        (0.05, 0.2),
                        (0.4, 0.2),
                        (0.5, 0.32),
                        (0.95, 0.32),
                        (0.95, 0.85),
                        (0.05, 0.85),
                    ],
                    true,
                    1.4,
                    color,
                );
            }
            Icon::Chevron => stroke(
                window,
                bounds,
                &[(0.2, 0.36), (0.5, 0.66), (0.8, 0.36)],
                false,
                1.6,
                color,
            ),
            Icon::Plus => {
                stroke(
                    window,
                    bounds,
                    &[(0.5, 0.15), (0.5, 0.85)],
                    false,
                    1.6,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.15, 0.5), (0.85, 0.5)],
                    false,
                    1.6,
                    color,
                );
            }
            Icon::Check => stroke(
                window,
                bounds,
                &[(0.15, 0.52), (0.4, 0.76), (0.86, 0.26)],
                false,
                1.8,
                color,
            ),
            Icon::Save => {
                stroke(
                    window,
                    bounds,
                    &[
                        (0.12, 0.12),
                        (0.72, 0.12),
                        (0.88, 0.28),
                        (0.88, 0.88),
                        (0.12, 0.88),
                    ],
                    true,
                    1.5,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.3, 0.12), (0.3, 0.38), (0.66, 0.38), (0.66, 0.12)],
                    false,
                    1.4,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.28, 0.88), (0.28, 0.58), (0.72, 0.58), (0.72, 0.88)],
                    false,
                    1.4,
                    color,
                );
            }
            Icon::Download => {
                stroke(
                    window,
                    bounds,
                    &[(0.5, 0.1), (0.5, 0.66)],
                    false,
                    1.6,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.27, 0.45), (0.5, 0.68), (0.73, 0.45)],
                    false,
                    1.6,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.12, 0.68), (0.12, 0.88), (0.88, 0.88), (0.88, 0.68)],
                    false,
                    1.5,
                    color,
                );
            }
            Icon::Refresh => {
                // Open circle arc, clockwise, with an arrow head at its end.
                let (cx, cy, r) = (0.5f32, 0.5f32, 0.36f32);
                let (a0, a1) = (30f32.to_radians(), 320f32.to_radians());
                let arc: Vec<(f32, f32)> = (0..=24)
                    .map(|i| {
                        let a = a0 + (a1 - a0) * i as f32 / 24.0;
                        (cx + r * a.cos(), cy + r * a.sin())
                    })
                    .collect();
                stroke(window, bounds, &arc, false, 1.6, color);
                let tip = (cx + r * a1.cos(), cy + r * a1.sin());
                let (tx, ty) = (-a1.sin(), a1.cos());
                let (nx, ny) = (a1.cos(), a1.sin());
                let back = (tip.0 - 0.17 * tx, tip.1 - 0.17 * ty);
                stroke(
                    window,
                    bounds,
                    &[
                        (back.0 + 0.13 * nx, back.1 + 0.13 * ny),
                        tip,
                        (back.0 - 0.13 * nx, back.1 - 0.13 * ny),
                    ],
                    false,
                    1.6,
                    color,
                );
            }
            Icon::Lock => {
                let arc: Vec<(f32, f32)> = (0..=10)
                    .map(|i| {
                        let a = std::f32::consts::PI * (1.0 + i as f32 / 10.0);
                        (0.5 + 0.22 * a.cos(), 0.42 + 0.3 * a.sin())
                    })
                    .collect();
                let mut shackle = vec![(0.28, 0.46)];
                shackle.extend(arc);
                shackle.push((0.72, 0.46));
                stroke(window, bounds, &shackle, false, 1.5, color);
                fill(
                    window,
                    bounds,
                    &[(0.15, 0.42), (0.85, 0.42), (0.85, 0.92), (0.15, 0.92)],
                    color,
                );
            }
            Icon::Trash => {
                stroke(
                    window,
                    bounds,
                    &[(0.1, 0.24), (0.9, 0.24)],
                    false,
                    1.5,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.37, 0.24), (0.37, 0.1), (0.63, 0.1), (0.63, 0.24)],
                    false,
                    1.4,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.2, 0.24), (0.27, 0.9), (0.73, 0.9), (0.8, 0.24)],
                    false,
                    1.5,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.42, 0.4), (0.42, 0.75)],
                    false,
                    1.3,
                    color,
                );
                stroke(
                    window,
                    bounds,
                    &[(0.58, 0.4), (0.58, 0.75)],
                    false,
                    1.3,
                    color,
                );
            }
            Icon::Star => {
                let mut pts = Vec::new();
                for i in 0..10 {
                    let r = if i % 2 == 0 { 0.48 } else { 0.2 };
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    pts.push((0.5 + r * a.cos(), 0.55 + r * a.sin()));
                }
                fill(window, bounds, &pts, color);
            }
        },
    )
    .w(px(w))
    .h(px(h))
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, n: usize) -> Vec<(f32, f32)> {
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}
