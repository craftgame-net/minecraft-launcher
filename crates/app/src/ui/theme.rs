//! Design tokens: the single source of truth for spacing, type, radii and
//! colour. Dark minimalism: translucent near-black surfaces over a dimmed
//! background, one green brand accent, no hard borders.

use gpui::{FontWeight, Hsla, SharedString, hsla, rgb};

// ----- window -----

pub const WINDOW_WIDTH: f32 = 540.0;
pub const WINDOW_HEIGHT: f32 = 720.0;
/// 6 px above and 5 px below the 28 px buttons, plus the 1 px bottom border
/// that is part of the bar.
pub const FRAME_BAR_PAD_TOP: f32 = 6.0;
pub const FRAME_BAR_PAD_BOTTOM: f32 = 5.0;
pub const FRAME_BAR_HEIGHT: f32 =
    FRAME_BAR_PAD_TOP + FRAME_BUTTON_HEIGHT + FRAME_BAR_PAD_BOTTOM + 1.0;
/// Window control hit area (minimise, close) inside the frame bar.
pub const FRAME_BUTTON_WIDTH: f32 = 40.0;
pub const FRAME_BUTTON_HEIGHT: f32 = 28.0;

// ----- spacing scale (4 / 8 / 12 / 16 / 24) -----

pub const SP1: f32 = 4.0;
pub const SP2: f32 = 8.0;
pub const SP3: f32 = 12.0;
pub const SP4: f32 = 16.0;
pub const SP6: f32 = 24.0;

/// Outer page margin; every screen aligns to it.
pub const PAGE_MARGIN: f32 = SP6;
/// Settings sidebar rule: the heading starts where the nav labels start, so
/// its left inset is the nav item's horizontal padding (SP3) inside the
/// sidebar padding (SP3). Vertically it sits PAGE_MARGIN (24) below the frame
/// bar like the page title, and SP4 above the first nav item.
pub const NAV_TEXT_INSET: f32 = SP3;
pub const NAV_HEADING_GAP: f32 = SP4;
/// Width of a full-width page column.
pub const PAGE_WIDTH: f32 = WINDOW_WIDTH - 2.0 * PAGE_MARGIN;
/// Widest content column on any screen. A larger window (tiling WM,
/// maximised) keeps the background full-bleed and centres the content.
pub const CONTENT_MAX_WIDTH: f32 = PAGE_WIDTH;

// ----- type scale -----

/// Family of the bundled UI font (see `shell::register_fonts`).
const FONT_FAMILY: &str = "Golos Text";

/// Body font family; the only place the UI font is named.
pub fn font_family() -> SharedString {
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var("CGNML_FONT_FAMILY")
        .ok()
        .filter(|f| !f.is_empty())
    {
        return f.into();
    }
    FONT_FAMILY.into()
}

/// Font family for page and dialog titles; same as the body font unless the
/// debug-only `CGNML_FONT_HEADING` override is set.
pub fn font_heading() -> SharedString {
    #[cfg(debug_assertions)]
    if let Some(f) = std::env::var("CGNML_FONT_HEADING")
        .ok()
        .filter(|f| !f.is_empty())
    {
        return f.into();
    }
    font_family()
}

pub const TEXT_CAPTION: f32 = 11.0;
pub const TEXT_BODY: f32 = 13.0;
pub const TEXT_LEAD: f32 = 15.0;
pub const TEXT_TITLE: f32 = 20.0;

pub const WEIGHT_STRONG: FontWeight = FontWeight::SEMIBOLD;
pub const WEIGHT_BOLD: FontWeight = FontWeight::BOLD;

// ----- radii -----

pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;
pub const RADIUS_PILL: f32 = 999.0;
/// Track and fill of every progress bar (fully round ends).
pub const RADIUS_PROGRESS: f32 = RADIUS_PILL;

// ----- control sizes -----

pub const CONTROL_HEIGHT: f32 = 36.0;
pub const CONTROL_HEIGHT_LG: f32 = 48.0;

// ----- colour helpers -----

pub fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

pub fn black(alpha: f32) -> Hsla {
    hsla(0., 0., 0., alpha)
}

pub fn white(alpha: f32) -> Hsla {
    hsla(0., 0., 1., alpha)
}

// ----- backdrop -----

/// Window colour before the background image loads.
pub fn window_bg() -> Hsla {
    hex(0x0e0e0d)
}

/// Uniform dim over the background image (the "blurred" look).
pub fn scrim() -> Hsla {
    black(0.55)
}

/// Strong dim behind a modal or a settings page.
pub fn scrim_strong() -> Hsla {
    black(0.62)
}

// ----- surfaces -----

/// Card on the dimmed background.
pub fn surface() -> Hsla {
    hsla(0., 0., 0.05, 0.72)
}

/// Opaque-ish surface for dialogs and popups.
pub fn surface_modal() -> Hsla {
    hsla(0., 0., 0.075, 0.96)
}

/// Hover lift on a surface or a ghost control.
pub fn hover_overlay() -> Hsla {
    white(0.07)
}

pub fn pressed_overlay() -> Hsla {
    white(0.12)
}

/// Field and inset control background.
pub fn field() -> Hsla {
    white(0.07)
}

pub fn field_hover() -> Hsla {
    white(0.10)
}

pub fn hairline() -> Hsla {
    white(0.08)
}

// ----- text -----

pub fn text() -> Hsla {
    white(0.96)
}

pub fn text_dim() -> Hsla {
    white(0.66)
}

pub fn text_faint() -> Hsla {
    white(0.42)
}

pub fn text_disabled() -> Hsla {
    white(0.32)
}

// ----- brand accent (the existing craftgame greens) -----

pub fn accent() -> Hsla {
    hex(0x23aa23)
}

pub fn accent_hover() -> Hsla {
    hex(0x2fc22f)
}

pub fn accent_pressed() -> Hsla {
    hex(0x1f8c0b)
}

/// Accent text on a dark surface.
pub fn accent_text() -> Hsla {
    hex(0x5ddc4a)
}

/// Faint accent wash (selected row, badge).
pub fn accent_wash() -> Hsla {
    hex(0x23aa23).opacity(0.18)
}

/// Keyboard focus ring.
pub fn focus_ring() -> Hsla {
    hex(0x43c628).opacity(0.85)
}

// ----- semantic colours -----

pub fn danger() -> Hsla {
    hex(0xf13737)
}

pub fn danger_wash() -> Hsla {
    hex(0xf13737).opacity(0.16)
}

pub fn warning() -> Hsla {
    hex(0xff886d)
}

pub fn slider_ok() -> Hsla {
    accent()
}

pub fn slider_warn() -> Hsla {
    hex(0xe8c44b)
}

pub fn slider_danger() -> Hsla {
    hex(0xe86060)
}

// ----- window frame bar -----

pub fn frame_hover() -> Hsla {
    white(0.10)
}

pub fn frame_active() -> Hsla {
    white(0.16)
}

pub fn frame_close_hover() -> Hsla {
    danger().opacity(0.92)
}

pub fn frame_close_active() -> Hsla {
    hex(0xc22a2a).opacity(0.95)
}

/// Link colour inside rich text.
pub fn link() -> Hsla {
    accent_text()
}

// ----- motion -----

/// Hover, press and focus feedback.
pub const MOTION_FAST: std::time::Duration = std::time::Duration::from_millis(120);
/// State changes: toggles, tabs, progress, list items.
pub const MOTION_BASE: std::time::Duration = std::time::Duration::from_millis(200);
/// Screen and dialog transitions.
pub const MOTION_SLOW: std::time::Duration = std::time::Duration::from_millis(320);
/// Vertical drift of entering screens and dialogs, in px.
pub const MOTION_SLIDE: f32 = 8.0;
