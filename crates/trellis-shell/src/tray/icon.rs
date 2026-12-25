//! Tray icon pixels: `IconPixmap` conversion, size choice, PNG decoding, resampling, and the
//! freedesktop icon-theme lookup for `IconName`.
//!
//! Everything here produces an [`IconImage`]: premultiplied `[B, G, R, A]` bytes, the layout
//! the bar's `wl_shm` canvas already uses (see [`crate::canvas`]), so drawing an icon is a
//! plain source-over blit.
//!
//! ## Rules (and where they come from)
//! - **`IconPixmap`** is `a(iiay)`: width, height, and ARGB32 pixels in **network byte order**
//!   (`[A, R, G, B]` per pixel, straight alpha), per the `StatusNotifierItem` spec. swaybar's
//!   `swaybar/tray/item.c` (MIT) converts with `ntohl` the same way.
//! - **Which size**: [`choose_size`] takes the smallest image at least as large as the
//!   target, else the largest one: downscaling stays crisp, upscaling blurs. (swaybar takes the
//!   nearest size, waybar the largest.)
//! - **Theme lookup** ([`IconSearch`]): the XDG Icon Theme spec order. The item's own
//!   `IconThemePath` first, then the user's theme (`gtk-icon-theme-name` from
//!   `~/.config/gtk-3.0/settings.ini`, else `[Icons] Theme` in `~/.config/kdeglobals`), the
//!   themes it `Inherits`, then `hicolor`, then `pixmaps`. Within one theme the directory
//!   closest from above wins; an earlier theme always beats a later one. swaybar's
//!   `swaybar/tray/icon.c` (MIT) and waybar (GTK's `GtkIconTheme`) follow the same spec.
//! - **PNG only.** No SVG rasteriser is in the dependency tree (`resvg`/`usvg` are not), so an
//!   icon that only exists as SVG reports [`IconLookup::SvgOnly`] and the bar draws a fallback
//!   glyph. Breeze ships most status icons as SVG; `hicolor` PNGs (`nm-applet`, Insync) and
//!   `IconPixmap` items (Qt apps such as `KeePassXC`) are covered.
//! - **Dark monochrome icons** ([`readable_on`]): apps ship them for light panels, and nothing in
//!   the protocol says which kind an app sent. GTK and KDE avoid the question with symbolic icons
//!   recoloured by the theme, which needs the SVG. Trellis looks at the pixels when it draws: an
//!   icon that is nearly black, has no colour and hardly differs from the bar takes on the bar's
//!   text colour.
//! - **Absolute `IconName`**: Electron apps (Discord) put a full path to a PNG in `IconName`;
//!   that path is used directly.
//!
//! Nothing here panics: sizes are bounded ([`MAX_ICON_DIM`], [`MAX_ICON_FILE_BYTES`]), every
//! index goes through `get`, and malformed data yields `None`.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use egui::Color32;

/// Largest width or height accepted from a pixmap or PNG (bigger ones are rejected).
pub const MAX_ICON_DIM: u32 = 1024;

/// Largest icon file read from disk, in bytes.
pub const MAX_ICON_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Largest `index.theme` read, in bytes (Breeze's is about 40 KiB).
const MAX_INDEX_THEME_BYTES: u64 = 512 * 1024;

/// How many themes an `Inherits` chain may visit.
const MAX_THEME_CHAIN: usize = 8;

/// How many directory entries one level of an `IconThemePath` scan reads.
const MAX_SCAN_ENTRIES: usize = 512;

/// A decoded icon: premultiplied `[B, G, R, A]` pixels, row-major, no padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl IconImage {
    /// Wraps `bgra` (premultiplied, `width * height * 4` bytes).
    ///
    /// Returns `None` for a zero or oversized dimension or a length mismatch.
    #[must_use]
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 || width > MAX_ICON_DIM || height > MAX_ICON_DIM {
            return None;
        }
        let len = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
        (bgra.len() == len).then_some(Self {
            width,
            height,
            bgra,
        })
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The premultiplied `[B, G, R, A]` bytes.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.bgra
    }

    /// The pixel at `(x, y)` as `[B, G, R, A]`, or transparent outside the image.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let idx = (u64::from(y) * u64::from(self.width) + u64::from(x)) * 4;
        usize::try_from(idx)
            .ok()
            .and_then(|i| self.bgra.get(i..i.checked_add(4)?))
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .unwrap_or([0; 4])
    }
}

/// Premultiplies one 8-bit channel by alpha, rounding to nearest.
const fn premultiply(c: u8, a: u8) -> u8 {
    let t = (c as u32) * (a as u32) + 128;
    let v = (t + (t >> 8)) >> 8;
    // `v <= 255` because `c, a <= 255`.
    #[allow(clippy::cast_possible_truncation)]
    let out = v as u8;
    out
}

/// Converts one `IconPixmap` entry (ARGB32, network byte order, straight alpha) to an image.
///
/// Returns `None` for non-positive or oversized dimensions, or when `data` is shorter than
/// `width * height * 4` bytes (extra trailing bytes are ignored).
#[must_use]
pub fn argb_pixmap_to_image(width: i32, height: i32, data: &[u8]) -> Option<IconImage> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if width == 0 || height == 0 || width > MAX_ICON_DIM || height > MAX_ICON_DIM {
        return None;
    }
    let len = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    let src = data.get(..len)?;
    let mut out = Vec::with_capacity(len);
    for px in src.as_chunks::<4>().0 {
        let [alpha, red, green, blue] = *px;
        out.extend_from_slice(&[
            premultiply(blue, alpha),
            premultiply(green, alpha),
            premultiply(red, alpha),
            alpha,
        ]);
    }
    IconImage::new(width, height, out)
}

/// Picks which of the `(width, height)` candidates to use for a `target`-pixel icon.
///
/// The smallest whose larger side is `>= target` wins, else the largest. Ties keep the
/// first. `None` when `sizes` is empty.
#[must_use]
pub fn choose_size(sizes: &[(u32, u32)], target: u32) -> Option<usize> {
    let side = |&(w, h): &(u32, u32)| w.max(h);
    let above = sizes
        .iter()
        .enumerate()
        .filter(|(_, s)| side(s) >= target)
        .min_by_key(|(i, s)| (side(s), *i))
        .map(|(i, _)| i);
    above.or_else(|| {
        sizes
            .iter()
            .enumerate()
            .max_by_key(|(i, s)| (side(s), std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
    })
}

/// Bilinear sample of `img` at continuous coordinates `(fx, fy)` (pixel centres at `+0.5`),
/// returned as premultiplied `[B, G, R, A]` floats; edges clamp.
fn sample(img: &IconImage, fx: f32, fy: f32) -> [f32; 4] {
    #[allow(clippy::cast_precision_loss)]
    let (max_x, max_y) = (img.width as f32 - 1.0, img.height as f32 - 1.0);
    let cx = (fx - 0.5).clamp(0.0, max_x);
    let cy = (fy - 0.5).clamp(0.0, max_y);
    let (x0, y0) = (cx.floor(), cy.floor());
    let (tx, ty) = (cx - x0, cy - y0);
    // In range: clamped to `0..=dim-1` above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (ix, iy) = (x0 as u32, y0 as u32);
    let p = |dx: u32, dy: u32| {
        let px = img.pixel(
            ix.saturating_add(dx).min(img.width - 1),
            iy.saturating_add(dy).min(img.height - 1),
        );
        px.map(f32::from)
    };
    let corners = [p(0, 0), p(1, 0), p(0, 1), p(1, 1)];
    let mut out = [0.0_f32; 4];
    for (ch, o) in out.iter_mut().enumerate() {
        let get = |corner: usize| {
            corners
                .get(corner)
                .and_then(|v| v.get(ch))
                .copied()
                .unwrap_or(0.0)
        };
        let top = get(0).mul_add(1.0 - tx, get(1) * tx);
        let bottom = get(2).mul_add(1.0 - tx, get(3) * tx);
        *o = top.mul_add(1.0 - ty, bottom * ty);
    }
    out
}

/// Scales `img` to fit a `target × target` square (aspect kept, centred, transparent margins).
///
/// Downscaling averages a grid of bilinear samples per output pixel (up to 8×8), so
/// a 256 px icon shrunk to 20 px does not alias; upscaling is bilinear. A `target` of 0 or
/// above [`MAX_ICON_DIM`] is clamped into range.
#[must_use]
pub fn scale_to_fit(img: &IconImage, target: u32) -> IconImage {
    let target = target.clamp(1, MAX_ICON_DIM);
    if img.width == target && img.height == target {
        return img.clone();
    }
    let longest = img.width.max(img.height);
    let fit = |d: u32| {
        (u64::from(d) * u64::from(target) / u64::from(longest)).clamp(1, u64::from(target))
    };
    let (dw, dh) = (
        u32::try_from(fit(img.width)).unwrap_or(target),
        u32::try_from(fit(img.height)).unwrap_or(target),
    );
    let (ox, oy) = ((target - dw) / 2, (target - dh) / 2);
    #[allow(clippy::cast_precision_loss)]
    let (sx, sy) = (img.width as f32 / dw as f32, img.height as f32 / dh as f32);
    // Samples per axis: enough to cover each source pixel under a downscale.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (sx.max(sy).ceil() as u32).clamp(1, 8);
    #[allow(clippy::cast_precision_loss)]
    let nf = n as f32;
    let len = usize::try_from(u64::from(target) * u64::from(target) * 4).unwrap_or(0);
    let mut out = vec![0_u8; len];
    for y in 0..dh {
        for x in 0..dw {
            let mut acc = [0.0_f32; 4];
            for j in 0..n {
                for i in 0..n {
                    #[allow(clippy::cast_precision_loss)]
                    let (fx, fy) = (
                        (x as f32 + (i as f32 + 0.5) / nf) * sx,
                        (y as f32 + (j as f32 + 0.5) / nf) * sy,
                    );
                    let s = sample(img, fx, fy);
                    for (a, v) in acc.iter_mut().zip(s) {
                        *a += v;
                    }
                }
            }
            let idx = (u64::from(y + oy) * u64::from(target) + u64::from(x + ox)) * 4;
            let Some(dst) = usize::try_from(idx)
                .ok()
                .and_then(|i| out.get_mut(i..i.checked_add(4)?))
            else {
                continue;
            };
            for (d, a) in dst.iter_mut().zip(acc) {
                // Clamped to 0..=255 before the cast.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let byte = (a / (nf * nf)).round().clamp(0.0, 255.0) as u8;
                *d = byte;
            }
        }
    }
    IconImage::new(target, target, out).unwrap_or_else(|| img.clone())
}

/// Brightest channel a pixel of a "nearly black" icon may have.
const NEAR_BLACK: u8 = 96;
/// Largest difference between a grey pixel's channels (`#2e3436`, a usual panel grey, has 8).
const MAX_GREY_SPREAD: u8 = 24;
/// Share of an icon that may be brighter or more colourful than that: resampling leftovers, not a
/// badge.
const STRAY_SHARE: f32 = 0.02;
/// Pixels fainter than this do not count: their colour is mostly rounding error.
const MIN_COUNTED_ALPHA: u8 = 32;
/// Contrast (WCAG 2) below which an icon is hard to see; 3 is what WCAG asks of graphics.
const MIN_CONTRAST: f32 = 3.0;
/// How much darker than the new colour the darkest parts of a recoloured icon are, so that a
/// drawing in two dark greys stays a drawing.
const SHADE_DEPTH: f32 = 0.4;

/// WCAG relative luminance of an opaque sRGB colour.
fn luminance([red, green, blue]: [u8; 3]) -> f32 {
    let linear = |c: u8| {
        let c = f32::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.0722f32.mul_add(
        linear(blue),
        0.2126f32.mul_add(linear(red), 0.7152 * linear(green)),
    )
}

/// WCAG contrast ratio of two colours, 1 (the same) to 21.
fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A premultiplied pixel's own colour as `[R, G, B]`.
fn straight_rgb([blue, green, red, alpha]: [u8; 4]) -> [u8; 3] {
    let up = |c: u8| {
        let full = (u32::from(c) * 255 + u32::from(alpha) / 2) / u32::from(alpha.max(1));
        u8::try_from(full).unwrap_or(u8::MAX)
    };
    [up(red), up(green), up(blue)]
}

/// The brightest grey of a nearly black icon without colour; `None` for any other icon.
fn darkness(img: &IconImage) -> Option<u8> {
    let (mut total, mut stray, mut brightest) = (0.0_f32, 0.0_f32, 0_u8);
    for px in img.bgra.as_chunks::<4>().0 {
        let alpha = px[3];
        if alpha < MIN_COUNTED_ALPHA {
            continue;
        }
        let rgb = straight_rgb(*px);
        let high = rgb.into_iter().max().unwrap_or(0);
        let low = rgb.into_iter().min().unwrap_or(0);
        total += f32::from(alpha);
        if high > NEAR_BLACK || high - low > MAX_GREY_SPREAD {
            stray += f32::from(alpha);
        } else {
            brightest = brightest.max(high);
        }
    }
    (total > 0.0 && stray <= total * STRAY_SHARE).then_some(brightest)
}

/// `img` recoloured so that it can be seen on `background`, or `None` if it is fine as it is.
///
/// Only a nearly black icon without colour is ever changed, and only where it hardly stands out:
/// black on a light bar stays black. The shape is kept, and so are differences between its greys.
/// The new colour is `preferred` (the bar's text colour), or white or black if that would not
/// stand out either.
#[must_use]
pub fn readable_on(img: &IconImage, background: Color32, preferred: Color32) -> Option<IconImage> {
    let brightest = darkness(img)?;
    let rgb = |c: Color32| [c.r(), c.g(), c.b()];
    let background = rgb(background);
    if contrast([brightest; 3], background) >= MIN_CONTRAST {
        return None;
    }
    let color = if contrast(rgb(preferred), background) >= MIN_CONTRAST {
        rgb(preferred)
    } else if contrast([255; 3], background) >= contrast([0; 3], background) {
        [255; 3]
    } else {
        [0; 3]
    };
    let mut out = Vec::with_capacity(img.bgra.len());
    for px in img.bgra.as_chunks::<4>().0 {
        let alpha = px[3];
        let grey = straight_rgb(*px).into_iter().max().unwrap_or(0);
        let below = f32::from(brightest.saturating_sub(grey)) / f32::from(NEAR_BLACK);
        let shade = below.mul_add(-SHADE_DEPTH, 1.0);
        let part = |c: u8| {
            // In range: a colour channel times 0.6 to 1.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let shaded = (f32::from(c) * shade).round().clamp(0.0, 255.0) as u8;
            premultiply(shaded, alpha)
        };
        let [red, green, blue] = color;
        out.extend_from_slice(&[part(blue), part(green), part(red), alpha]);
    }
    IconImage::new(img.width, img.height, out)
}

/// Decodes a PNG (any colour type and bit depth) into a premultiplied image.
///
/// Returns `None` for malformed data or an image larger than [`MAX_ICON_DIM`].
#[must_use]
pub fn decode_png(bytes: &[u8]) -> Option<IconImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width > MAX_ICON_DIM || height > MAX_ICON_DIM {
        return None;
    }
    let mut buf = vec![0_u8; reader.output_buffer_size()?];
    let out = reader.next_frame(&mut buf).ok()?;
    let channels = match out.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    if out.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let mut bgra =
        Vec::with_capacity(usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?);
    let row_bytes = usize::try_from(width).ok()?.checked_mul(channels)?;
    for row in buf
        .chunks(out.line_size.max(1))
        .take(usize::try_from(height).ok()?)
    {
        let row = row.get(..row_bytes)?;
        for px in row.chunks_exact(channels) {
            let at = |i: usize| px.get(i).copied().unwrap_or(0);
            let [red, green, blue, alpha] = match channels {
                1 => [at(0), at(0), at(0), 255],
                2 => [at(0), at(0), at(0), at(1)],
                3 => [at(0), at(1), at(2), 255],
                _ => [at(0), at(1), at(2), at(3)],
            };
            bgra.extend_from_slice(&[
                premultiply(blue, alpha),
                premultiply(green, alpha),
                premultiply(red, alpha),
                alpha,
            ]);
        }
    }
    IconImage::new(width, height, bgra)
}

/// Reads at most `limit` bytes of the regular file `path` (`None` if missing, unreadable,
/// larger or something else). Clients name these files, so opening never waits (a FIFO would)
/// and the type is checked on the open file, which nobody can swap any more.
fn read_bounded(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (u64::try_from(bytes.len()).ok()? <= limit).then_some(bytes)
}

/// Reads and decodes the PNG at `path` (bounded by [`MAX_ICON_FILE_BYTES`]).
#[must_use]
pub fn load_png(path: &Path) -> Option<IconImage> {
    decode_png(&read_bounded(path, MAX_ICON_FILE_BYTES)?)
}

/// One `[Directory]` section of an `index.theme`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeDir {
    /// Directory path relative to the theme root (`22x22/apps`).
    pub subdir: String,
    /// Nominal size in device pixels (`Size × Scale`).
    pub pixels: u32,
}

/// The parts of an `index.theme` the lookup uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexTheme {
    /// Parent themes from `Inherits=`, in order.
    pub inherits: Vec<String>,
    /// Icon directories from `Directories=` and `ScaledDirectories=` that have a `Size`.
    pub dirs: Vec<ThemeDir>,
}

/// Parses an `index.theme` (a desktop-entry style INI file). Unknown keys are ignored;
/// directories without a valid `Size` are skipped; `Scale` defaults to 1.
#[must_use]
pub fn parse_index_theme(text: &str) -> IndexTheme {
    let mut section = String::new();
    let mut listed: Vec<String> = Vec::new();
    let mut inherits = Vec::new();
    let mut sizes: HashMap<String, (Option<u32>, u32)> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            name.clone_into(&mut section);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let list = || {
            value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        if section == "Icon Theme" {
            match key {
                "Inherits" => inherits.extend(list()),
                "Directories" | "ScaledDirectories" => listed.extend(list()),
                _ => {}
            }
        } else {
            let entry = sizes.entry(section.clone()).or_insert((None, 1));
            match key {
                "Size" => entry.0 = value.parse().ok().filter(|s| *s > 0),
                "Scale" => entry.1 = value.parse().ok().filter(|s| *s > 0).unwrap_or(1),
                _ => {}
            }
        }
    }
    let mut dirs = Vec::new();
    for subdir in listed {
        if dirs.iter().any(|d: &ThemeDir| d.subdir == subdir) {
            continue;
        }
        if let Some((Some(size), scale)) = sizes.get(&subdir) {
            dirs.push(ThemeDir {
                subdir,
                pixels: size.saturating_mul(*scale),
            });
        }
    }
    IndexTheme { inherits, dirs }
}

/// The nominal pixel size encoded in an icon path component (`22x22` → 22, `22x22@2` → 44).
fn size_from_component(component: &str) -> Option<u32> {
    let (dims, scale) = component
        .split_once('@')
        .map_or((component, Some(1)), |(d, s)| (d, s.parse().ok()));
    let (w, h) = dims.split_once('x')?;
    let w: u32 = w.parse().ok()?;
    let _: u32 = h.parse().ok()?;
    w.checked_mul(scale?)
}

/// Picks the candidate closest from above (see [`choose_size`]) out of `(pixels, path)` hits.
fn best_hit(hits: Vec<(u32, PathBuf)>, target: u32) -> Option<PathBuf> {
    let sizes: Vec<(u32, u32)> = hits.iter().map(|(p, _)| (*p, *p)).collect();
    let idx = choose_size(&sizes, target)?;
    hits.into_iter().nth(idx).map(|(_, p)| p)
}

/// Whether `name` is a safe icon name (no path separators, no `..`, bounded length).
fn valid_icon_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\0'])
        && name != "."
        && name != ".."
}

/// What an icon-name lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconLookup {
    /// A PNG to decode.
    Png(PathBuf),
    /// Only an SVG exists (no rasteriser in the tree): draw the fallback glyph.
    SvgOnly,
    /// Nothing by that name.
    Missing,
}

/// The freedesktop icon-theme search path and theme chain, with parsed `index.theme` files
/// cached. Build one per tray thread ([`Self::from_env`]) or with explicit roots in tests.
#[derive(Debug, Clone)]
pub struct IconSearch {
    /// Icon roots in priority order (`~/.icons`, `$XDG_DATA_HOME/icons`, `$XDG_DATA_DIRS/icons`).
    bases: Vec<PathBuf>,
    /// Fallback directories searched last (`$XDG_DATA_DIRS/pixmaps`).
    pixmap_dirs: Vec<PathBuf>,
    /// The user's theme, if any (its `Inherits` chain is resolved lazily).
    user_theme: Option<String>,
    /// Resolved theme chain, built on first lookup.
    chain: Option<Vec<String>>,
    /// Parsed `index.theme` per `<base>/<theme>`.
    index_cache: HashMap<PathBuf, Option<IndexTheme>>,
}

impl IconSearch {
    /// A search over explicit roots (tests and [`Self::from_env`]).
    #[must_use]
    pub fn new(bases: Vec<PathBuf>, pixmap_dirs: Vec<PathBuf>, user_theme: Option<String>) -> Self {
        Self {
            bases,
            pixmap_dirs,
            user_theme: user_theme.filter(|t| valid_icon_name(t)),
            chain: None,
            index_cache: HashMap::new(),
        }
    }

    /// The search the XDG Base Directory and Icon Theme specs describe for this user.
    #[must_use]
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let env_dir = |var: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let data_home =
            env_dir("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let config_home =
            env_dir("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
        let data_dirs: Vec<PathBuf> = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map_or_else(
                || {
                    vec![
                        PathBuf::from("/usr/local/share"),
                        PathBuf::from("/usr/share"),
                    ]
                },
                |s| {
                    s.split(':')
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute())
                        .collect()
                },
            );
        let mut bases = Vec::new();
        bases.extend(home.as_ref().map(|h| h.join(".icons")));
        bases.extend(data_home.map(|d| d.join("icons")));
        bases.extend(data_dirs.iter().map(|d| d.join("icons")));
        let pixmaps = data_dirs.iter().map(|d| d.join("pixmaps")).collect();
        let theme = config_home.as_deref().and_then(user_icon_theme);
        Self::new(bases, pixmaps, theme)
    }

    /// The parsed `index.theme` of `theme` under `base` (cached).
    fn index(&mut self, base: &Path, theme: &str) -> Option<IndexTheme> {
        let root = base.join(theme);
        self.index_cache
            .entry(root.clone())
            .or_insert_with(|| {
                read_bounded(&root.join("index.theme"), MAX_INDEX_THEME_BYTES)
                    .and_then(|b| String::from_utf8(b).ok())
                    .map(|t| parse_index_theme(&t))
            })
            .clone()
    }

    /// The theme chain: the user theme, its `Inherits` (breadth first), then `hicolor`.
    fn chain(&mut self) -> Vec<String> {
        if let Some(chain) = &self.chain {
            return chain.clone();
        }
        let mut chain: Vec<String> = Vec::new();
        let mut queue: std::collections::VecDeque<String> =
            self.user_theme.iter().cloned().collect();
        while let Some(theme) = queue.pop_front() {
            if chain.len() >= MAX_THEME_CHAIN || chain.contains(&theme) || !valid_icon_name(&theme)
            {
                continue;
            }
            for base in self.bases.clone() {
                if let Some(index) = self.index(&base, &theme) {
                    queue.extend(index.inherits);
                    break;
                }
            }
            chain.push(theme);
        }
        if !chain.iter().any(|t| t == "hicolor") {
            chain.push("hicolor".to_owned());
        }
        self.chain = Some(chain.clone());
        chain
    }

    /// Finds the best file for icon `name` at `target` device pixels.
    ///
    /// `theme_path` is the item's `IconThemePath` (searched first, including a few levels of
    /// subdirectories, since apps ship both flat and `hicolor`-shaped trees). An absolute
    /// `name` ending in `.png` is used as-is.
    pub fn lookup(&mut self, name: &str, theme_path: Option<&Path>, target: u32) -> IconLookup {
        let path = Path::new(name);
        if path.is_absolute() {
            return match path.extension().and_then(|e| e.to_str()) {
                Some("png") if path.is_file() => IconLookup::Png(path.to_path_buf()),
                Some("svg") if path.is_file() => IconLookup::SvgOnly,
                _ => IconLookup::Missing,
            };
        }
        if !valid_icon_name(name) {
            return IconLookup::Missing;
        }
        let mut svg_seen = false;
        if let Some(dir) = theme_path.filter(|p| p.is_absolute()) {
            let mut hits = Vec::new();
            scan_for(dir, name, 0, None, &mut hits, &mut svg_seen);
            if let Some(best) = best_hit(hits, target) {
                return IconLookup::Png(best);
            }
        }
        for theme in self.chain() {
            let mut hits = Vec::new();
            for base in self.bases.clone() {
                let Some(index) = self.index(&base, &theme) else {
                    continue;
                };
                let root = base.join(&theme);
                for dir in &index.dirs {
                    let d = root.join(&dir.subdir);
                    let png = d.join(format!("{name}.png"));
                    if png.is_file() {
                        hits.push((dir.pixels, png));
                    } else if d.join(format!("{name}.svg")).is_file() {
                        svg_seen = true;
                    }
                }
            }
            if let Some(best) = best_hit(hits, target) {
                return IconLookup::Png(best);
            }
        }
        for dir in &self.pixmap_dirs {
            let png = dir.join(format!("{name}.png"));
            if png.is_file() {
                return IconLookup::Png(png);
            }
            svg_seen |= dir.join(format!("{name}.svg")).is_file();
        }
        if svg_seen {
            IconLookup::SvgOnly
        } else {
            IconLookup::Missing
        }
    }
}

/// Collects `<name>.png` files under `dir` (depth ≤ 3) with the size their path implies
/// (`22x22` components; 0 when none), noting whether an SVG of that name was seen.
fn scan_for(
    dir: &Path,
    name: &str,
    depth: u32,
    size: Option<u32>,
    hits: &mut Vec<(u32, PathBuf)>,
    svg_seen: &mut bool,
) {
    let png = dir.join(format!("{name}.png"));
    if png.is_file() {
        hits.push((size.unwrap_or(0), png));
    }
    *svg_seen |= dir.join(format!("{name}.svg")).is_file();
    if depth >= 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.take(MAX_SCAN_ENTRIES).flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let sub = entry.path();
            let comp_size = entry.file_name().to_str().and_then(size_from_component);
            scan_for(&sub, name, depth + 1, comp_size.or(size), hits, svg_seen);
        }
    }
}

/// The user's icon theme: `gtk-icon-theme-name` in `gtk-3.0/settings.ini`, else
/// `[Icons] Theme` in `kdeglobals`, under `config_home`.
#[must_use]
pub fn user_icon_theme(config_home: &Path) -> Option<String> {
    let read = |rel: &str| {
        read_bounded(&config_home.join(rel), 256 * 1024).and_then(|b| String::from_utf8(b).ok())
    };
    if let Some(text) = read("gtk-3.0/settings.ini")
        && let Some(theme) = ini_value(&text, "Settings", "gtk-icon-theme-name")
    {
        return Some(theme);
    }
    read("kdeglobals").and_then(|t| ini_value(&t, "Icons", "Theme"))
}

/// The value of `key` in `[section]` of an INI text (quotes trimmed), if non-empty.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = "";
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name;
        } else if current == section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let v = v.trim().trim_matches('"').trim();
            return (!v.is_empty()).then(|| v.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn argb_network_order_converts_to_premultiplied_bgra() -> TestResult {
        // Two pixels: opaque red, half-transparent white.
        let data = [255, 255, 0, 0, 128, 255, 255, 255];
        let img = argb_pixmap_to_image(2, 1, &data).ok_or("convert")?;
        assert_eq!(img.pixel(0, 0), [0, 0, 255, 255]);
        assert_eq!(img.pixel(1, 0), [128, 128, 128, 128]);
        assert_eq!(img.pixel(2, 0), [0; 4], "outside");
        // Trailing bytes are ignored; short data, bad sizes are rejected.
        assert!(argb_pixmap_to_image(1, 1, &data).is_some());
        assert!(argb_pixmap_to_image(2, 2, &data).is_none());
        assert!(argb_pixmap_to_image(0, 1, &data).is_none());
        assert!(argb_pixmap_to_image(-1, 1, &data).is_none());
        assert!(argb_pixmap_to_image(2000, 1, &[0; 8000]).is_none());
        Ok(())
    }

    /// A 10 x 10 icon whose first `count` pixels are `first` and whose others are `rest`
    /// (premultiplied `[B, G, R, A]`).
    fn two_colours(first: [u8; 4], count: usize, rest: [u8; 4]) -> Option<IconImage> {
        let pixels = [first.repeat(count), rest.repeat(100 - count)].concat();
        IconImage::new(10, 10, pixels)
    }

    const DARK_BAR: Color32 = Color32::from_rgb(0x1c, 0x20, 0x1d);
    const TEXT: Color32 = Color32::from_rgb(0xe6, 0xeb, 0xe4);

    #[test]
    fn a_dark_grey_icon_takes_the_text_colour_and_keeps_its_shape() -> TestResult {
        // Opaque #2e3436, an edge pixel of the same grey at half alpha, black, and nothing.
        let mut pixels = [0x36, 0x34, 0x2e, 255].repeat(97);
        pixels.extend([0x1b, 0x1a, 0x17, 128, 0, 0, 0, 255, 0, 0, 0, 0]);
        let icon = IconImage::new(10, 10, pixels).ok_or("icon")?;
        let seen = readable_on(&icon, DARK_BAR, TEXT).ok_or("not changed")?;
        assert_eq!(seen.pixel(0, 0), [0xe4, 0xeb, 0xe6, 255]);
        let edge = seen.pixel(7, 9);
        assert_eq!(edge[3], 128, "alpha is kept");
        assert!(edge[1].abs_diff(0xeb / 2) <= 2, "{edge:?}");
        assert_eq!(seen.pixel(9, 9), [0; 4]);
        // The black part is still darker than the grey one, and visible.
        let [_, green, _, _] = seen.pixel(8, 9);
        assert!((140..0xd8).contains(&green), "{green}");
        assert!(contrast([green; 3], [0x1c, 0x20, 0x1d]) > MIN_CONTRAST);
        Ok(())
    }

    #[test]
    fn coloured_bright_and_empty_icons_are_left_alone() -> TestResult {
        let black = [0, 0, 0, 255];
        for (what, first, count, rest) in [
            ("navy", [70, 10, 10, 255], 100, black),
            ("a red badge", [30, 20, 220, 255], 5, black),
            ("a white drawing on black", [255; 4], 10, black),
            ("mid grey", [140, 140, 140, 255], 100, black),
            ("nothing", [0; 4], 100, black),
            ("a faint shadow", [0, 0, 0, 20], 100, black),
        ] {
            let icon = two_colours(first, count, rest).ok_or("icon")?;
            assert_eq!(readable_on(&icon, DARK_BAR, TEXT), None, "{what}");
        }
        // One stray pixel in a hundred does not make an icon colourful.
        let stray = two_colours([30, 20, 220, 255], 1, black).ok_or("icon")?;
        assert!(readable_on(&stray, DARK_BAR, TEXT).is_some());
        Ok(())
    }

    #[test]
    fn the_background_decides_whether_and_how_an_icon_changes() -> TestResult {
        let black = two_colours([0, 0, 0, 255], 100, [0; 4]).ok_or("icon")?;
        for light in [Color32::WHITE, Color32::from_rgb(0x80, 0x80, 0x80)] {
            assert_eq!(readable_on(&black, light, TEXT), None);
        }
        // A text colour that cannot be seen either is no help.
        let seen = readable_on(&black, DARK_BAR, Color32::from_rgb(0x30, 0x30, 0x30));
        assert_eq!(seen.ok_or("not changed")?.pixel(0, 0), [255; 4]);
        // A bar in a middle grey hides dark grey but not black.
        let grey = two_colours([90, 90, 90, 255], 100, [0; 4]).ok_or("icon")?;
        let middle = Color32::from_rgb(0x90, 0x90, 0x90);
        let seen = readable_on(&grey, middle, middle).ok_or("not changed")?;
        assert_eq!(seen.pixel(0, 0), [0, 0, 0, 255]);
        Ok(())
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((contrast([0; 3], [255; 3]) - 21.0).abs() < 0.01);
        assert!((contrast([9; 3], [9; 3]) - 1.0).abs() < 0.001);
        // #767676 on white is the well-known 4.54.
        assert!((contrast([0x76; 3], [255; 3]) - 4.54).abs() < 0.01);
    }

    #[test]
    fn size_choice_prefers_the_smallest_at_least_target_else_the_largest() {
        let sizes = [(16, 16), (48, 48), (22, 22), (32, 32)];
        assert_eq!(choose_size(&sizes, 20), Some(2));
        assert_eq!(choose_size(&sizes, 22), Some(2));
        assert_eq!(choose_size(&sizes, 23), Some(3));
        assert_eq!(choose_size(&sizes, 40), Some(1));
        assert_eq!(choose_size(&sizes, 64), Some(1), "none big enough: largest");
        assert_eq!(choose_size(&sizes, 0), Some(0));
        assert_eq!(choose_size(&[], 22), None);
        // Non-square: the longer side counts.
        assert_eq!(choose_size(&[(10, 30), (24, 24)], 26), Some(0));
        // Ties keep the first.
        assert_eq!(choose_size(&[(8, 8), (8, 8)], 32), Some(0));
        assert_eq!(choose_size(&[(40, 40), (40, 40)], 32), Some(0));
    }

    #[test]
    fn scaling_fits_centres_and_averages() -> TestResult {
        // 4×2 opaque white → 8×8: 8×4 white band centred vertically.
        let white = IconImage::new(4, 2, vec![255; 32]).ok_or("img")?;
        let up = scale_to_fit(&white, 8);
        assert_eq!((up.width(), up.height()), (8, 8));
        assert_eq!(up.pixel(0, 1), [0; 4], "top margin");
        assert_eq!(up.pixel(0, 2), [255; 4]);
        assert_eq!(up.pixel(7, 5), [255; 4]);
        assert_eq!(up.pixel(7, 6), [0; 4], "bottom margin");
        // A 2×2 checker of opaque black/white averages to grey at 1×1.
        let checker = IconImage::new(
            2,
            2,
            vec![
                0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
            ],
        )
        .ok_or("img")?;
        let down = scale_to_fit(&checker, 1);
        assert_eq!(down.pixel(0, 0), [128, 128, 128, 255]);
        // Same size is a copy; target 0 clamps to 1.
        assert_eq!(scale_to_fit(&checker, 2), checker);
        assert_eq!(scale_to_fit(&checker, 0).width(), 1);
        Ok(())
    }

    fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header()?;
            writer.write_image_data(rgba)?;
        }
        Ok(out)
    }

    #[test]
    fn png_decodes_premultiplied_and_rejects_garbage() -> TestResult {
        let bytes = encode_png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128])?;
        let img = decode_png(&bytes).ok_or("decode")?;
        assert_eq!(img.pixel(0, 0), [0, 0, 255, 255]);
        assert_eq!(img.pixel(1, 0), [128, 0, 0, 128]);
        assert!(decode_png(b"not a png").is_none());
        assert!(decode_png(&[]).is_none());
        assert!(decode_png(bytes.get(..20).ok_or("slice")?).is_none());
        Ok(())
    }

    #[test]
    fn index_theme_parsing_reads_inherits_sizes_and_scales() {
        let text = "[Icon Theme]\nName=T\nInherits=breeze, hicolor\nDirectories=16x16/apps,22x22/status,bad\nScaledDirectories=22x22@2/status\n\n[16x16/apps]\nSize=16\n[22x22/status]\nSize=22\nType=Fixed\n[22x22@2/status]\nSize=22\nScale=2\n[bad]\nSize=zero\n";
        let idx = parse_index_theme(text);
        assert_eq!(
            idx.inherits,
            vec!["breeze".to_owned(), "hicolor".to_owned()]
        );
        let dirs: Vec<(&str, u32)> = idx
            .dirs
            .iter()
            .map(|d| (d.subdir.as_str(), d.pixels))
            .collect();
        assert_eq!(
            dirs,
            vec![
                ("16x16/apps", 16),
                ("22x22/status", 22),
                ("22x22@2/status", 44)
            ]
        );
        assert_eq!(parse_index_theme(""), IndexTheme::default());
        assert_eq!(size_from_component("48x48"), Some(48));
        assert_eq!(size_from_component("22x22@2"), Some(44));
        assert_eq!(size_from_component("scalable"), None);
        assert_eq!(size_from_component("axb"), None);
    }

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(tag: &str) -> std::io::Result<Self> {
            let dir = std::env::temp_dir().join(format!(
                "trellis-tray-icons-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }

        fn write(&self, rel: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, bytes)?;
            Ok(path)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn theme_lookup_follows_the_chain_sizes_and_svg_fallback() -> TestResult {
        let t = TempTree::new("chain")?;
        let png = encode_png(1, 1, &[1, 2, 3, 255])?;
        t.write(
            "icons/mine/index.theme",
            b"[Icon Theme]\nInherits=parent\nDirectories=16x16/apps,32x32/apps,scalable/apps\n[16x16/apps]\nSize=16\n[32x32/apps]\nSize=32\n[scalable/apps]\nSize=48\nType=Scalable\n",
        )?;
        let small = t.write("icons/mine/16x16/apps/app.png", &png)?;
        let big = t.write("icons/mine/32x32/apps/app.png", &png)?;
        t.write("icons/mine/scalable/apps/vector.svg", b"<svg/>")?;
        t.write(
            "icons/parent/index.theme",
            b"[Icon Theme]\nDirectories=22x22/status\n[22x22/status]\nSize=22\n",
        )?;
        let inherited = t.write("icons/parent/22x22/status/net.png", &png)?;
        t.write(
            "icons/hicolor/index.theme",
            b"[Icon Theme]\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\n",
        )?;
        let hicolor = t.write("icons/hicolor/48x48/apps/vector.png", &png)?;
        let pixmap = t.write("pixmaps/legacy.png", &png)?;

        let mut search = IconSearch::new(
            vec![t.0.join("icons")],
            vec![t.0.join("pixmaps")],
            Some("mine".to_owned()),
        );
        assert_eq!(
            search.lookup("app", None, 16),
            IconLookup::Png(small.clone())
        );
        assert_eq!(search.lookup("app", None, 20), IconLookup::Png(big.clone()));
        assert_eq!(search.lookup("app", None, 64), IconLookup::Png(big));
        assert_eq!(search.lookup("net", None, 40), IconLookup::Png(inherited));
        // SVG in the user theme, PNG in hicolor: the PNG wins (no rasteriser).
        assert_eq!(search.lookup("vector", None, 22), IconLookup::Png(hicolor));
        assert_eq!(search.lookup("legacy", None, 22), IconLookup::Png(pixmap));
        assert_eq!(search.lookup("nothing", None, 22), IconLookup::Missing);
        assert_eq!(search.lookup("../app", None, 22), IconLookup::Missing);
        assert_eq!(search.lookup("", None, 22), IconLookup::Missing);

        t.write("icons/mine/scalable/apps/only-svg.svg", b"<svg/>")?;
        assert_eq!(search.lookup("only-svg", None, 22), IconLookup::SvgOnly);

        // The item's IconThemePath beats every theme, flat or hicolor-shaped.
        let flat = t.write("app-icons/app.png", &png)?;
        assert_eq!(
            search.lookup("app", Some(&t.0.join("app-icons")), 16),
            IconLookup::Png(flat)
        );
        t.write("nested/hicolor/24x24/status/tray.png", &png)?;
        let n48 = t.write("nested/hicolor/48x48/status/tray.png", &png)?;
        assert_eq!(
            search.lookup("tray", Some(&t.0.join("nested")), 30),
            IconLookup::Png(n48)
        );
        // An absolute PNG path is used directly.
        let abs = small.to_string_lossy().into_owned();
        assert_eq!(search.lookup(&abs, None, 22), IconLookup::Png(small));
        Ok(())
    }

    #[test]
    fn user_theme_comes_from_gtk_then_kdeglobals() -> TestResult {
        let t = TempTree::new("usertheme")?;
        assert_eq!(user_icon_theme(&t.0), None);
        t.write(
            "kdeglobals",
            b"[General]\nTheme=nope\n[Icons]\nTheme=breeze-dark\n",
        )?;
        assert_eq!(user_icon_theme(&t.0).as_deref(), Some("breeze-dark"));
        t.write(
            "gtk-3.0/settings.ini",
            b"[Settings]\ngtk-icon-theme-name=\"Papirus\"\n",
        )?;
        assert_eq!(user_icon_theme(&t.0).as_deref(), Some("Papirus"));
        Ok(())
    }
}
