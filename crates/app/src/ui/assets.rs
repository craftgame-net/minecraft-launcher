//! Embedded images. Remote images (background, server icons, skins are
//! loaded by URL through GPUI's HTTP client, which `main` must install.

use std::sync::Arc;

use gpui::{Image, ImageFormat};

/// Animated brand logo (300x300, 3 frames).
const LOADING_GIF: &[u8] = include_bytes!("../../assets/Loading.gif");

pub fn logo() -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Gif, LOADING_GIF.to_vec()))
}

/// Integer scale of the 8x8 head. The landing shows it at 48 px, so 12 px
/// per texel is an exact 2:1 step down on 1x and 1:1 on 2x displays.
pub const HEAD_SCALE: u32 = 12;

/// Default skin (Steve) from the game assets, the landing placeholder.
const STEVE_SKIN: &[u8] = include_bytes!("../../assets/steve.png");

/// The Steve head rendered like a real one; decoded once at startup.
pub fn steve_head() -> Arc<Image> {
    let png = cgnml_core::skin::render_head_png(STEVE_SKIN, HEAD_SCALE).unwrap_or_default();
    Arc::new(Image::from_bytes(ImageFormat::Png, png))
}

/// Integer scale of the 16x32 skin figure; the card box is 48x96.
pub const SKIN_SCALE: u32 = 3;
