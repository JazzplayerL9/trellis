//! What is behind the windows: a quiet generated gradient, or the `[theme] wallpaper`.
//!
//! This module makes the pictures; [`Backdrop`] (`changing`) decides which one shows, loads
//! wallpapers on their own thread, and fades from the day's to the night's.
//!
//! Limits on a wallpaper: a regular file of at most [`MAX_WALLPAPER_BYTES`], at most
//! [`MAX_WALLPAPER_SIDE`] pixels a side and [`MAX_WALLPAPER_PIXELS`] in all, PNG (`png`) or
//! JPEG (`zune-jpeg`; both crates were already in the dependency tree). It is scaled to cover
//! the output, cropping what does not fit, by averaging source pixels.
//!
//! **Lining up day and night:** a pair such as `forest_day.jpg` and `forest_night.jpg` often is
//! one scene in two crops: the same width (or height), but one keeps more sky. Scaled to cover
//! one by one, the two would differ in size and everything would swim during the fade. If the
//! pictures share a side they are therefore both scaled by the larger of their two factors, so
//! the same detail lands on the same pixel. Both are cropped around their centre, which is
//! right for pictures cropped evenly.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use trellis_proto::config::{RgbaColor, ThemeConfig};

use super::shape::px;
use crate::headless_render::Framebuffer;

mod changing;

pub use changing::Backdrop;

/// Largest wallpaper file read.
pub const MAX_WALLPAPER_BYTES: u64 = 64 * 1024 * 1024;
/// Largest wallpaper width or height, pixels.
pub const MAX_WALLPAPER_SIDE: u32 = 16_384;
/// Most pixels in a wallpaper (an 8K picture with headroom).
pub const MAX_WALLPAPER_PIXELS: u64 = 40_000_000;

/// Replaces a leading `~/` with `$HOME`.
fn expand_home(path: &str) -> Option<PathBuf> {
    path.strip_prefix("~/").map_or_else(
        || Some(PathBuf::from(path)),
        |rest| std::env::var_os("HOME").map(|home| Path::new(&home).join(rest)),
    )
}

/// Reads, decodes and scales a wallpaper to cover `width` x `height`, lined up with `partner`
/// (the picture it fades to and from) if that shares its width or height. A partner that cannot
/// be read is ignored.
///
/// # Errors
/// Says why the file cannot be used: not a regular file, over a limit, or not a valid PNG or
/// JPEG.
pub fn load_wallpaper(
    path: &Path,
    partner: Option<&Path>,
    width: u32,
    height: u32,
) -> Result<Framebuffer, String> {
    let picture = decode(&read_file(path)?)?;
    let partner = partner.and_then(|p| picture_size(&read_file(p).ok()?));
    picture.cover(width, height, partner)
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    // `metadata` first: opening a FIFO would block forever.
    let meta = std::fs::metadata(path).map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_WALLPAPER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_WALLPAPER_BYTES {
        return Err(format!("larger than {MAX_WALLPAPER_BYTES} bytes"));
    }
    Ok(bytes)
}

// The content decides what a file is, not its name.
const PNG_START: &[u8] = b"\x89PNG";
const JPEG_START: &[u8] = &[0xff, 0xd8];

fn decode(bytes: &[u8]) -> Result<Picture, String> {
    if bytes.starts_with(PNG_START) {
        decode_png(bytes)
    } else if bytes.starts_with(JPEG_START) {
        decode_jpeg(bytes)
    } else {
        Err("neither PNG nor JPEG".to_owned())
    }
}

/// Width and height from a picture's header.
fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = if bytes.starts_with(PNG_START) {
        let reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .ok()?;
        (reader.info().width, reader.info().height)
    } else if bytes.starts_with(JPEG_START) {
        jpeg_header(bytes).ok()?.1
    } else {
        return None;
    };
    check_size(width, height).ok()?;
    Some((width, height))
}

/// A decoded picture: tightly packed 8-bit RGB.
struct Picture {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn check_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || width.max(height) > MAX_WALLPAPER_SIDE || pixels > MAX_WALLPAPER_PIXELS {
        return Err(format!("unsupported size {width}x{height}"));
    }
    Ok(())
}

fn decode_png(bytes: &[u8]) -> Result<Picture, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|err| err.to_string())?;
    let (width, height) = (reader.info().width, reader.info().height);
    check_size(width, height)?;
    let size = reader.output_buffer_size().ok_or("image too large")?;
    let mut data = vec![0; size];
    let frame = reader
        .next_frame(&mut data)
        .map_err(|err| err.to_string())?;
    data.truncate(frame.buffer_size());
    let rgb = match frame.color_type {
        png::ColorType::Rgb => data,
        // Transparency has nothing behind it here: shown over black.
        png::ColorType::Rgba => over_black(data.as_chunks::<4>().0.iter().map(|p| {
            let [r, g, b, a] = *p;
            ([r, g, b], a)
        })),
        png::ColorType::Grayscale => data.iter().flat_map(|&v| [v; 3]).collect(),
        png::ColorType::GrayscaleAlpha => over_black(data.as_chunks::<2>().0.iter().map(|p| {
            let [v, a] = *p;
            ([v; 3], a)
        })),
        png::ColorType::Indexed => return Err("palette was not expanded".to_owned()),
    };
    Ok(Picture { width, height, rgb })
}

fn over_black(pixels: impl Iterator<Item = ([u8; 3], u8)>) -> Vec<u8> {
    pixels
        .flat_map(|(rgb, a)| {
            rgb.map(|c| u8::try_from((u16::from(c) * u16::from(a) + 127) / 255).unwrap_or(255))
        })
        .collect()
}

type Jpeg<'a> = zune_jpeg::JpegDecoder<zune_jpeg::zune_core::bytestream::ZCursor<&'a [u8]>>;

/// A decoder that has read the header, and the picture's size.
fn jpeg_header(bytes: &[u8]) -> Result<(Jpeg<'_>, (u32, u32)), String> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let side = usize::try_from(MAX_WALLPAPER_SIDE).unwrap_or(usize::MAX);
    let options = DecoderOptions::default()
        .set_max_width(side)
        .set_max_height(side)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = Jpeg::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|err| err.to_string())?;
    let (w, h) = decoder.dimensions().ok_or("no image size")?;
    let width = u32::try_from(w).map_err(|err| err.to_string())?;
    let height = u32::try_from(h).map_err(|err| err.to_string())?;
    Ok((decoder, (width, height)))
}

fn decode_jpeg(bytes: &[u8]) -> Result<Picture, String> {
    let (mut decoder, (width, height)) = jpeg_header(bytes)?;
    check_size(width, height)?;
    let rgb = decoder.decode().map_err(|err| err.to_string())?;
    Ok(Picture { width, height, rgb })
}

/// The factor that makes a `width` x `height` picture cover an output.
fn cover_scale((width, height): (u32, u32), out: (u32, u32)) -> f64 {
    let across = f64::from(out.0) / f64::from(width);
    across.max(f64::from(out.1) / f64::from(height))
}

/// Which source pixels an output pixel averages along one axis: `(first, one past last)`.
fn spans(source: u32, crop: f64, out: u32) -> Vec<(usize, usize)> {
    let start = (f64::from(source) - crop) / 2.0;
    let step = crop / f64::from(out.max(1));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let at = |v: f64| v.max(0.0) as usize;
    let last = usize::try_from(source).unwrap_or(usize::MAX);
    (0..out)
        .map(|i| {
            let from = at(f64::from(i).mul_add(step, start)).min(last.saturating_sub(1));
            let to = at((f64::from(i) + 1.0).mul_add(step, start).ceil());
            (from, to.clamp(from + 1, last.max(from + 1)))
        })
        .collect()
}

impl Picture {
    /// Scales and crops the picture around its centre so it fills `width` x `height`, at the
    /// same scale as a `partner` of the given size that shares a side with it.
    fn cover(
        &self,
        width: u32,
        height: u32,
        partner: Option<(u32, u32)>,
    ) -> Result<Framebuffer, String> {
        let bytes = u64::from(self.width) * u64::from(self.height) * 3;
        if u64::try_from(self.rgb.len()).ok() != Some(bytes) {
            return Err("decoded to an unexpected size".to_owned());
        }
        let own = cover_scale((self.width, self.height), (width, height));
        let scale = partner
            .filter(|p| p.0 == self.width || p.1 == self.height)
            .map_or(own, |p| own.max(cover_scale(p, (width, height))));
        if !scale.is_finite() || scale <= 0.0 {
            return Err("empty output".to_owned());
        }
        let columns = spans(self.width, f64::from(width) / scale, width);
        let rows = spans(self.height, f64::from(height) / scale, height);
        let stride = usize::try_from(self.width).map_err(|err| err.to_string())? * 3;
        let mut fb = Framebuffer::new(width, height, OPAQUE_BLACK);
        for (y, (top, bottom)) in (0..height).zip(rows) {
            let lines: Vec<&[u8]> = (top..bottom)
                .filter_map(|row| self.rgb.get(row * stride..(row + 1) * stride))
                .collect();
            for (pixel, &(left, right)) in fb.row_mut(0, y, width).iter_mut().zip(&columns) {
                let [r, g, b] = average(&lines, left, right);
                *pixel = [r, g, b, 255];
            }
        }
        Ok(fb)
    }
}

const OPAQUE_BLACK: RgbaColor = RgbaColor {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Mean color of columns `left..right` over `lines`.
fn average(lines: &[&[u8]], left: usize, right: usize) -> [u8; 3] {
    let mut sum = [0_u64; 3];
    let mut count = 0_u64;
    for line in lines {
        let (pixels, _) = line
            .get(left * 3..right * 3)
            .unwrap_or(&[])
            .as_chunks::<3>();
        for p in pixels {
            for (s, c) in sum.iter_mut().zip(p) {
                *s += u64::from(*c);
            }
            count += 1;
        }
    }
    let half = count / 2;
    sum.map(|s| {
        (s + half)
            .checked_div(count)
            .and_then(|v| u8::try_from(v).ok())
            .unwrap_or(0)
    })
}

/// The default backdrop: `background` darkened towards the bottom left, with a faint glow of
/// `accent` from the top right. Dithered, because so dark a gradient shows bands in 8 bits.
#[must_use]
#[allow(
    clippy::suboptimal_flops,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]
pub fn gradient(width: u32, height: u32, theme: &ThemeConfig) -> Framebuffer {
    let color = |hex: &str, fallback: [f32; 3]| {
        RgbaColor::parse_hex("theme", hex).map_or(fallback, |c| [c.r, c.g, c.b].map(f32::from))
    };
    let base = color(&theme.background, [28.0, 32.0, 29.0]);
    let accent = color(&theme.accent, [126.0, 168.0, 123.0]);
    let mut fb = Framebuffer::new(width, height, OPAQUE_BLACK);
    let (w, h) = (px(width.max(1)), px(height.max(1)));
    for y in 0..height {
        let v = px(y) / h;
        for (pixel, x) in fb.row_mut(0, y, width).iter_mut().zip(0..) {
            let u = px(x) / w;
            let shade = 0.62 + 0.38 * (0.5 * u + 0.5 * (1.0 - v));
            let (du, dv) = (u - 0.82, (v - 0.04) * h / w);
            let near = (1.0 - du.hypot(dv) / 0.85).max(0.0);
            let glow = 0.24 * near * near;
            let noise = dither(x, y);
            for (out, (b, a)) in pixel.iter_mut().zip(base.iter().zip(accent)) {
                let c = b * shade;
                *out = (c + (a - c) * glow + noise) as u8;
            }
        }
    }
    fb
}

/// Ordered-looking but pattern-free threshold in `0..1` (interleaved gradient noise,
/// J. Jimenez, "Next Generation Post Processing in Call of Duty", SIGGRAPH 2014).
#[allow(clippy::suboptimal_flops)]
fn dither(x: u32, y: u32) -> f32 {
    (52.982_918 * (0.067_110_56 * px(x) + 0.005_837_15 * px(y)).fract()).fract()
}

#[cfg(test)]
mod tests;
