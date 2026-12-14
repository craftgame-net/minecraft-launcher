//! Skin textures: fetching the raw PNG and drawing the front view.
//!
//! The server only serves the raw 64x64 (or legacy 64x32) texture, so the
//! launcher composes the flat front figure itself.

use std::path::PathBuf;

use crate::{endpoints, http, paths};

/// Width and height of the composed figure, in pixels.
pub const FIGURE_W: u32 = 16;
pub const FIGURE_H: u32 = 32;

/// Skins are tiny; anything bigger is not a skin.
const MAX_BYTES: usize = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum SkinError {
    #[error("not a valid skin PNG: {0}")]
    Decode(String),
    #[error("unsupported skin size {0}x{1}")]
    Size(u32, u32),
    #[error("invalid account uuid")]
    Uuid,
    #[error("invalid account name")]
    Name,
    #[error("skin request failed: {0}")]
    Fetch(String),
}

/// Straight-alpha RGBA image.
struct Rgba {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Rgba {
    fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ]
    }
}

/// Dashed lowercase form of a 32-hex or 36-char UUID.
pub fn dashed_uuid(uuid: &str) -> Option<String> {
    let hex: String = uuid.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    if uuid.len() == 36 && uuid.matches('-').count() != 4 {
        return None;
    }
    let h = hex.to_ascii_lowercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// The server resolves the player by NAME (`GET <API>/minecraft/skins/{name}.png`), not by
/// UUID. `None` for a name that is not a plain path segment.
pub fn skin_url(name: &str) -> Option<String> {
    let plain = !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    plain.then(|| endpoints::skin_url(name))
}

fn cache_path(dashed: &str) -> PathBuf {
    paths::launcher_dir()
        .join("skins")
        .join(format!("{dashed}.png"))
}

/// Returns the raw texture of the account: from the server (looked up by
/// the player `name`), else from the copy saved on disk (by `uuid`) by an
/// earlier run.
pub async fn fetch(uuid: &str, name: &str) -> Result<Vec<u8>, SkinError> {
    let dashed = dashed_uuid(uuid).ok_or(SkinError::Uuid)?;
    let url = skin_url(name).ok_or(SkinError::Name)?;
    let path = cache_path(&dashed);
    match download(&url).await {
        Ok(bytes) => {
            // Keep only textures that decode, so the cache never holds junk.
            decode(&bytes)?;
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, &bytes);
            Ok(bytes)
        }
        Err(err) => match std::fs::read(&path) {
            Ok(bytes) if decode(&bytes).is_ok() => Ok(bytes),
            _ => Err(err),
        },
    }
}

async fn download(url: &str) -> Result<Vec<u8>, SkinError> {
    let fail = |e: &dyn std::fmt::Display| SkinError::Fetch(e.to_string());
    let response = http::client().get(url).send().await.map_err(|e| fail(&e))?;
    if !response.status().is_success() {
        return Err(SkinError::Fetch(format!("status {}", response.status())));
    }
    let bytes = response.bytes().await.map_err(|e| fail(&e))?;
    if bytes.len() > MAX_BYTES {
        return Err(SkinError::Fetch("response too large".into()));
    }
    Ok(bytes.to_vec())
}

fn decode(bytes: &[u8]) -> Result<Rgba, SkinError> {
    let bad = |e: png::DecodingError| SkinError::Decode(e.to_string());
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(bad)?;
    let (w, h) = {
        let info = reader.info();
        (info.width, info.height)
    };
    // Reject before allocating: skins are 64x64 or 64x32, HD ones 2x or 4x.
    if w == 0 || w % 64 != 0 || w > 1024 || !(h == w || h * 2 == w) {
        return Err(SkinError::Size(w, h));
    }
    let mut buf = vec![0; reader.output_buffer_size().ok_or(SkinError::Size(w, h))?];
    let frame = reader.next_frame(&mut buf).map_err(bad)?;
    let src = &buf[..frame.buffer_size()];
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    match frame.color_type {
        png::ColorType::Rgba => data.extend_from_slice(src),
        png::ColorType::Rgb => src
            .as_chunks::<3>()
            .0
            .iter()
            .for_each(|p| data.extend_from_slice(&[p[0], p[1], p[2], 255])),
        png::ColorType::GrayscaleAlpha => src
            .as_chunks::<2>()
            .0
            .iter()
            .for_each(|p| data.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
        png::ColorType::Grayscale => src
            .iter()
            .for_each(|&g| data.extend_from_slice(&[g, g, g, 255])),
        png::ColorType::Indexed => return Err(SkinError::Decode("unexpanded palette".into())),
    }
    if data.len() != (w * h * 4) as usize {
        return Err(SkinError::Decode("truncated image".into()));
    }
    Ok(Rgba { w, h, data })
}

/// Source over destination, straight alpha.
fn blend(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as u32;
    if sa == 0 {
        return;
    }
    let da = dst[3] as u32;
    let out_a = sa * 255 + da * (255 - sa);
    for c in 0..3 {
        let v = src[c] as u32 * sa * 255 + dst[c] as u32 * da * (255 - sa);
        dst[c] = ((v + out_a / 2) / out_a) as u8;
    }
    dst[3] = ((out_a + 127) / 255) as u8;
}

/// Draws the texture region at `(sx, sy)` of size `w` x 12 (or `h`) onto the
/// figure at `(dx, dy)`, optionally mirrored (legacy left limbs).
struct Painter<'a> {
    skin: &'a Rgba,
    scale: u32,
    out: Vec<u8>,
}

impl Painter<'_> {
    fn part(&mut self, src: (u32, u32), size: (u32, u32), dst: (u32, u32), mirror: bool) {
        for y in 0..size.1 {
            for x in 0..size.0 {
                let sx = if mirror { size.0 - 1 - x } else { x };
                let p = self
                    .skin
                    .px((src.0 + sx) * self.scale, (src.1 + y) * self.scale);
                let i = (((dst.1 + y) * FIGURE_W + dst.0 + x) * 4) as usize;
                blend(&mut self.out[i..i + 4], p);
            }
        }
    }
}

/// Composes the 16x32 RGBA front view from a raw skin PNG.
pub fn compose_front(png_bytes: &[u8]) -> Result<Vec<u8>, SkinError> {
    let skin = decode(png_bytes)?;
    let scale = skin.w / 64;
    let legacy = skin.h * 2 == skin.w;
    let slim = !legacy && skin.px(47 * scale, 20 * scale)[3] == 0;
    let arm_w = if slim { 3 } else { 4 };
    let mut p = Painter {
        skin: &skin,
        scale,
        out: vec![0; (FIGURE_W * FIGURE_H * 4) as usize],
    };
    // Head and hat.
    p.part((8, 8), (8, 8), (4, 0), false);
    p.part((40, 8), (8, 8), (4, 0), false);
    // Body and jacket.
    p.part((20, 20), (8, 12), (4, 8), false);
    if !legacy {
        p.part((20, 36), (8, 12), (4, 8), false);
    }
    // Right arm (viewer's left) and left arm.
    p.part((44, 20), (arm_w, 12), (4 - arm_w, 8), false);
    let left_arm_x = 12;
    if legacy {
        p.part((44, 20), (arm_w, 12), (left_arm_x, 8), true);
    } else {
        p.part((36, 52), (arm_w, 12), (left_arm_x, 8), false);
        p.part((44, 36), (arm_w, 12), (4 - arm_w, 8), false);
        p.part((52, 52), (arm_w, 12), (left_arm_x, 8), false);
    }
    // Legs.
    p.part((4, 20), (4, 12), (4, 20), false);
    if legacy {
        p.part((4, 20), (4, 12), (8, 20), true);
    } else {
        p.part((4, 36), (4, 12), (4, 20), false);
        p.part((20, 52), (4, 12), (8, 20), false);
        p.part((4, 52), (4, 12), (8, 20), false);
    }
    Ok(p.out)
}

/// Head size in texels.
pub const HEAD_SIZE: u32 = 8;

/// Composes the 8x8 RGBA head (face plus hat layer) from a raw skin PNG.
pub fn compose_head(png_bytes: &[u8]) -> Result<Vec<u8>, SkinError> {
    let skin = decode(png_bytes)?;
    let mut out = vec![0; (HEAD_SIZE * HEAD_SIZE * 4) as usize];
    let scale = skin.w / 64;
    for origin in [8, 40] {
        for y in 0..HEAD_SIZE {
            for x in 0..HEAD_SIZE {
                let p = skin.px((origin + x) * scale, (8 + y) * scale);
                let i = ((y * HEAD_SIZE + x) * 4) as usize;
                blend(&mut out[i..i + 4], p);
            }
        }
    }
    Ok(out)
}

/// Encodes straight-alpha RGBA pixels of `w` x `h` scaled up by `factor`
/// with nearest-neighbour sampling.
fn encode_scaled(small: &[u8], w: u32, h: u32, factor: u32) -> Result<Vec<u8>, SkinError> {
    let f = factor.max(1);
    let (bw, bh) = (w * f, h * f);
    let mut big = Vec::with_capacity((bw * bh * 4) as usize);
    for y in 0..bh {
        for x in 0..bw {
            let i = (((y / f) * w + x / f) * 4) as usize;
            big.extend_from_slice(&small[i..i + 4]);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, bw, bh);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc
        .write_header()
        .map_err(|e| SkinError::Decode(e.to_string()))?;
    writer
        .write_image_data(&big)
        .map_err(|e| SkinError::Decode(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| SkinError::Decode(e.to_string()))?;
    Ok(out)
}

/// Composes the front view and encodes it as a PNG scaled up by `factor`
/// with nearest-neighbour sampling.
pub fn render_front_png(png_bytes: &[u8], factor: u32) -> Result<Vec<u8>, SkinError> {
    let small = compose_front(png_bytes)?;
    encode_scaled(&small, FIGURE_W, FIGURE_H, factor)
}

/// Composes the head and encodes it as a PNG scaled up by `factor` with
/// nearest-neighbour sampling.
pub fn render_head_png(png_bytes: &[u8], factor: u32) -> Result<Vec<u8>, SkinError> {
    let small = compose_head(png_bytes)?;
    encode_scaled(&small, HEAD_SIZE, HEAD_SIZE, factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    fn fill(img: &mut [u8], w: u32, rect: (u32, u32, u32, u32), c: [u8; 4]) {
        for y in rect.1..rect.1 + rect.3 {
            for x in rect.0..rect.0 + rect.2 {
                let i = ((y * w + x) * 4) as usize;
                img[i..i + 4].copy_from_slice(&c);
            }
        }
    }

    fn encode(img: &[u8], w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(img).unwrap();
        out
    }

    /// Opaque test skin: head red, body green, arms blue, legs white.
    fn skin(h: u32, slim: bool) -> Vec<u8> {
        let mut img = vec![0; (64 * h * 4) as usize];
        fill(&mut img, 64, (8, 8, 8, 8), RED);
        fill(&mut img, 64, (20, 20, 8, 12), GREEN);
        let arm_w = if slim { 3 } else { 4 };
        fill(&mut img, 64, (44, 20, arm_w, 12), BLUE);
        fill(&mut img, 64, (4, 20, 4, 12), WHITE);
        if h == 64 {
            fill(&mut img, 64, (36, 52, arm_w, 12), BLUE);
            fill(&mut img, 64, (20, 52, 4, 12), WHITE);
        }
        encode(&img, 64, h)
    }

    fn at(fig: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * FIGURE_W + x) * 4) as usize;
        [fig[i], fig[i + 1], fig[i + 2], fig[i + 3]]
    }

    #[test]
    fn classic_layout() {
        let fig = compose_front(&skin(64, false)).unwrap();
        assert_eq!(fig.len(), (FIGURE_W * FIGURE_H * 4) as usize);
        assert_eq!(at(&fig, 4, 0), RED);
        assert_eq!(at(&fig, 11, 7), RED);
        assert_eq!(at(&fig, 8, 10), GREEN);
        assert_eq!(at(&fig, 0, 8), BLUE);
        assert_eq!(at(&fig, 15, 19), BLUE);
        assert_eq!(at(&fig, 4, 20), WHITE);
        assert_eq!(at(&fig, 11, 31), WHITE);
        assert_eq!(at(&fig, 0, 0)[3], 0);
    }

    #[test]
    fn slim_arms_are_three_wide() {
        let fig = compose_front(&skin(64, true)).unwrap();
        assert_eq!(at(&fig, 0, 10)[3], 0);
        assert_eq!(at(&fig, 1, 10), BLUE);
        assert_eq!(at(&fig, 3, 10), BLUE);
        assert_eq!(at(&fig, 12, 10), BLUE);
        assert_eq!(at(&fig, 14, 10), BLUE);
        assert_eq!(at(&fig, 15, 10)[3], 0);
    }

    #[test]
    fn legacy_mirrors_limbs() {
        let mut img = vec![0; 64 * 32 * 4];
        fill(&mut img, 64, (44, 20, 4, 12), BLUE);
        fill(&mut img, 64, (44, 20, 1, 12), RED); // outer edge of the arm
        fill(&mut img, 64, (4, 20, 4, 12), WHITE);
        let fig = compose_front(&encode(&img, 64, 32)).unwrap();
        assert_eq!(at(&fig, 0, 8), RED);
        assert_eq!(at(&fig, 15, 8), RED);
        assert_eq!(at(&fig, 12, 8), BLUE);
        assert_eq!(at(&fig, 8, 25), WHITE);
    }

    #[test]
    fn overlay_is_composited() {
        let mut img = vec![0; 64 * 64 * 4];
        fill(&mut img, 64, (8, 8, 8, 8), RED);
        fill(&mut img, 64, (40, 8, 8, 8), [0, 0, 255, 255]);
        // Hat: left half opaque blue, right half fully transparent,
        // one half-transparent pixel.
        fill(&mut img, 64, (44, 8, 4, 8), [0, 0, 0, 0]);
        fill(&mut img, 64, (44, 8, 1, 1), [0, 0, 255, 128]);
        let fig = compose_front(&encode(&img, 64, 64)).unwrap();
        assert_eq!(at(&fig, 4, 0), BLUE);
        assert_eq!(at(&fig, 8, 1), RED);
        let mixed = at(&fig, 8, 0);
        assert_eq!(mixed[3], 255);
        assert!(mixed[0] > 100 && mixed[0] < 155 && mixed[2] > 100 && mixed[2] < 155);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(compose_front(b"definitely not a png").is_err());
        assert!(compose_front(&[]).is_err());
        let wrong_size = encode(&vec![0; 10 * 10 * 4], 10, 10);
        assert!(matches!(
            compose_front(&wrong_size),
            Err(SkinError::Size(10, 10))
        ));
        let truncated = &skin(64, false)[..40];
        assert!(compose_front(truncated).is_err());
    }

    #[test]
    fn rendered_png_is_scaled() {
        let out = render_front_png(&skin(64, false), 3).unwrap();
        let d = png::Decoder::new(std::io::Cursor::new(&out));
        let r = d.read_info().unwrap();
        assert_eq!((r.info().width, r.info().height), (48, 96));
    }

    fn head_at(head: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * HEAD_SIZE + x) * 4) as usize;
        [head[i], head[i + 1], head[i + 2], head[i + 3]]
    }

    #[test]
    fn head_classic() {
        let head = compose_head(&skin(64, false)).unwrap();
        assert_eq!(head.len(), 8 * 8 * 4);
        assert_eq!(head_at(&head, 0, 0), RED);
        assert_eq!(head_at(&head, 7, 7), RED);
        let legacy = compose_head(&skin(32, false)).unwrap();
        assert_eq!(head_at(&legacy, 3, 3), RED);
    }

    #[test]
    fn head_hat_alpha() {
        let mut img = vec![0; 64 * 64 * 4];
        fill(&mut img, 64, (8, 8, 8, 8), RED);
        fill(&mut img, 64, (40, 8, 4, 8), BLUE);
        fill(&mut img, 64, (44, 8, 1, 1), [0, 0, 255, 128]);
        let head = compose_head(&encode(&img, 64, 64)).unwrap();
        assert_eq!(head_at(&head, 0, 0), BLUE);
        assert_eq!(head_at(&head, 4, 1), RED);
        let mixed = head_at(&head, 4, 0);
        assert_eq!(mixed[3], 255);
        assert!(mixed[0] > 100 && mixed[0] < 155 && mixed[2] > 100 && mixed[2] < 155);
    }

    #[test]
    fn head_hd_is_sampled_down() {
        // 128x128: every texel is a 2x2 block, sampled at its corner.
        let mut img = vec![0; 128 * 128 * 4];
        fill(&mut img, 128, (16, 16, 16, 16), GREEN);
        fill(&mut img, 128, (16, 16, 1, 1), RED);
        let head = compose_head(&encode(&img, 128, 128)).unwrap();
        assert_eq!(head_at(&head, 0, 0), RED);
        assert_eq!(head_at(&head, 1, 0), GREEN);
    }

    #[test]
    fn head_garbage_is_an_error() {
        assert!(render_head_png(b"definitely not a png", 4).is_err());
        assert!(render_head_png(&[], 4).is_err());
    }

    #[test]
    fn head_png_is_scaled() {
        let out = render_head_png(&skin(64, false), 12).unwrap();
        let r = png::Decoder::new(std::io::Cursor::new(&out))
            .read_info()
            .unwrap();
        assert_eq!((r.info().width, r.info().height), (96, 96));
    }

    #[test]
    fn uuid_forms() {
        let d = "018f0b5e-363a-743c-8d4b-25b2cce3d931";
        assert_eq!(dashed_uuid(d).as_deref(), Some(d));
        assert_eq!(dashed_uuid(&d.replace('-', "")).as_deref(), Some(d));
        assert!(dashed_uuid("../../etc/passwd").is_none());
        assert!(dashed_uuid("").is_none());
    }
}
