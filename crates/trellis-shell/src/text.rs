//! Shared text engine for every software-rendered shell surface: font lookup, shaping,
//! measuring, ellipsizing and anti-aliased drawing into `wl_shm` canvases.
//!
//! The layer-shell bar ([`crate::layer_shell`]), the `Super+N` note popup
//! ([`crate::note_popup`]) and the lock screen ([`crate::lock_screen`]) all draw text through
//! one [`TextRenderer`]. It shapes with real fonts (proportional advances, kerning, full Unicode
//! case and punctuation) and rasterizes at the surface's buffer scale, so text is drawn at its
//! final pixel size and never upscaled. If no font can be loaded it falls back to the built-in
//! [`crate::pixel_font`] so a surface never shows nothing; the fallback is logged once per
//! family.
//!
//! # Units
//! All sizes here are **buffer pixels**. Callers convert a configured point size with
//! [`font_px`], which uses the CSS/fontconfig convention of 96 DPI (`px = pt × 96 / 72`) and
//! multiplies by the integer output scale, the same conversion Pango (waybar, hyprlock) and
//! fcft (fuzzel) apply.
//!
//! # Pipeline
//! 1. **Lookup** ([`SystemFontLocator`]): `fc-match -s` with the configured family
//!    (`theme.font_family`, `bar.font_family`), keeping the best match plus a few
//!    coverage-adding fallbacks from fontconfig's sorted, trimmed list. If `fc-match` is
//!    missing or yields nothing loadable, a short list of well-known distribution paths
//!    (Noto Sans, `DejaVu` Sans, Liberation Sans, Adwaita Sans) is tried.
//! 2. **Per-character face choice**: each character uses the first face whose `cmap` maps it
//!    (fcft-style fallback), so a missing glyph in the primary font comes from a fallback
//!    instead of a box.
//! 3. **Shaping** with `harfrust` (the Rust port of `HarfBuzz`): GSUB/GPOS kerning and
//!    ligatures, one shaping run per face.
//! 4. **Rasterizing** with `skrifa` outlines, light (vertical-only) hinting like fontconfig's
//!    default `hintslight`, at a quarter-pixel horizontal sub-pixel position, filled by
//!    `vello_cpu` into an 8-bit coverage mask. Masks are cached per face, glyph, size and
//!    sub-pixel bin.
//! 5. **Compositing** each mask into the canvas with premultiplied source-over
//!    ([`Canvas::blend`]).
//!
//! # Research (Rule #5), from upstream source and docs; see `ATTRIBUTION.md`
//! - **waybar** and **hyprlock** lay text out with Pango on cairo; fonts come from a CSS
//!   `font-family` (waybar) or a `font_family` option (hyprlock) that Pango resolves through
//!   fontconfig, so generic aliases like `sans-serif` follow the user's fontconfig setup.
//! - **fuzzel** uses **fcft**: a fontconfig pattern (`Family:size=N`), the primary face from
//!   `FcFontMatch`, and per-glyph fallback through the `FcFontSort` list; glyphs are rendered by
//!   `FreeType` as 8-bit masks and composited with pixman. Trellis copies that shape (match,
//!   sorted fallbacks, per-glyph coverage masks) without linking any C library.
//! - **COSMIC** uses `cosmic-text` (fontdb, rustybuzz/harfrust, swash): capable, but a full
//!   layout engine with its own font database that bypasses fontconfig aliases, and several
//!   crates Trellis does not otherwise build.
//! - **Rasterizer candidates**: `fontdue` and `ab_glyph` are small and pure Rust but neither
//!   shapes (no GPOS kerning, no ligatures) nor hints; `swash` shapes, hints and scales but adds
//!   its own font parser next to the one `egui` already ships.
//!
//! **Choice:** `skrifa` + `harfrust` + `vello_cpu`. They are pure Rust (MIT / MIT-or-Apache),
//! are exactly the stack `egui`/`epaint` 0.37 already compiles into this binary (so the
//! dependency tree and `Cargo.lock` gain no new crates), and together give shaping, kerning,
//! hinting and high-quality anti-aliasing. Fontconfig is reached through its `fc-match` CLI
//! instead of a `-sys` crate so the build needs no C headers and a missing fontconfig only
//! means the well-known-path / pixel-font fallbacks are used.
//!
//! # Known limits
//! Text is shaped as one left-to-right line per call (no bidi reordering of mixed-direction
//! strings, no line wrapping), and colour (emoji) glyphs are not drawn; bitmap-only faces are
//! skipped when building the fallback chain.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use egui::Color32;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, HintingInstance, OutlinePen, SmoothMode, Target};
use skrifa::{FontRef, GlyphId, MetadataProvider as _};
use thiserror::Error;
use tracing::{info, warn};
use vello_cpu::kurbo::{self, Shape as _};

use crate::canvas::Canvas;
use crate::pixel_font::{GLYPH_H, draw_text_bgra, text_pixel_width};

/// Points to CSS pixels at the conventional 96 DPI (`96 / 72`).
pub const PX_PER_PT: f32 = 96.0 / 72.0;

/// Largest font file read from disk (bytes); bigger files are skipped.
pub const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Most faces kept in a fallback chain (primary included).
pub const MAX_FACES: usize = 5;

/// Longest a single `fc-match` call may run before it is abandoned.
pub const FC_MATCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Largest glyph mask edge, in pixels; bigger outlines are not drawn.
const MAX_MASK_EDGE: f64 = 1024.0;

/// Cached glyph masks per renderer before the cache is reset.
const MAX_CACHED_GLYPHS: usize = 4096;

/// Sub-pixel positions per pixel for horizontal glyph placement.
const SUBPIXEL_BINS: f32 = 4.0;

/// Converts a point size to buffer pixels for an output with integer `scale`.
///
/// Non-finite or non-positive sizes fall back to 13 pt; the result is clamped to
/// `1.0..=512.0` px so later arithmetic stays well behaved.
#[must_use]
pub fn font_px(pt: f32, scale: u32) -> f32 {
    let pt = if pt.is_finite() && pt > 0.0 { pt } else { 13.0 };
    // Output scales are small integers (1..=4 by config); the cast is exact.
    #[allow(clippy::cast_precision_loss)]
    let s = scale.clamp(1, 16) as f32;
    (pt * PX_PER_PT * s).clamp(1.0, 512.0)
}

/// Errors from building a [`TextRenderer`] out of font data.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TextError {
    /// No font data was supplied.
    #[error("no font faces were supplied")]
    NoFaces,
    /// A supplied font could not be parsed or has no scalable outlines.
    #[error("font {label} is unusable: {reason}")]
    BadFont {
        /// Where the font came from (a path or a caller-supplied label).
        label: String,
        /// Why it was rejected.
        reason: String,
    },
}

/// One font file (or one face of a collection) to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFile {
    /// Path of the `.ttf` / `.otf` / `.ttc` file.
    pub path: PathBuf,
    /// Face index inside a collection (`0` for single-face files).
    pub index: u32,
}

/// Finds font files for a family name; swappable so tests never depend on host fonts.
pub trait FontLocator {
    /// Returns candidate files for `family`, best match first. May be empty.
    fn locate(&self, family: &str) -> Vec<FontFile>;
}

/// The production locator: `fc-match -s`, then well-known distribution paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFontLocator;

/// Font files tried, in order, when fontconfig is unavailable or yields nothing usable.
pub const WELL_KNOWN_FONT_PATHS: &[&str] = &[
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
];

impl FontLocator for SystemFontLocator {
    fn locate(&self, family: &str) -> Vec<FontFile> {
        let mut files = fc_match_sorted(family).unwrap_or_default();
        files.extend(
            WELL_KNOWN_FONT_PATHS
                .iter()
                .map(Path::new)
                .filter(|p| p.is_file())
                .map(|p| FontFile {
                    path: p.to_path_buf(),
                    index: 0,
                }),
        );
        files
    }
}

/// Escapes a family name for a fontconfig pattern (`\`, `-`, `:` and `,` are syntax).
#[must_use]
pub fn escape_fc_family(family: &str) -> String {
    let mut out = String::with_capacity(family.len());
    for ch in family.trim().chars().filter(|c| !c.is_control()) {
        if matches!(ch, '\\' | '-' | ':' | ',') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Parses `fc-match --format='%{file}\t%{index}\t%{fontformat}\t%{weight}\t%{slant}\n'`
/// output, keeping scalable `TrueType`/`CFF` faces in order, without duplicates.
///
/// Fallbacks must share the best match's weight and slant (when both are reported), so a
/// sorted list such as `Noto Sans, DejaVu Sans, DejaVu Sans Bold, …` never borrows a bold or
/// oblique glyph for a missing character in regular text.
#[must_use]
pub fn parse_fc_match_output(output: &str) -> Vec<FontFile> {
    let mut files: Vec<FontFile> = Vec::new();
    let mut primary_style: Option<(Option<u32>, Option<u32>)> = None;
    for line in output.lines() {
        let mut parts = line.split('\t');
        let (Some(path), Some(index)) = (parts.next(), parts.next()) else {
            continue;
        };
        let format = parts.next().unwrap_or("");
        let weight = parts.next().and_then(|w| w.trim().parse::<u32>().ok());
        let slant = parts.next().and_then(|w| w.trim().parse::<u32>().ok());
        if path.is_empty() || !Path::new(path).is_absolute() {
            continue;
        }
        if !format.is_empty() && format != "TrueType" && format != "CFF" {
            continue;
        }
        let Ok(index) = index.trim().parse::<u32>() else {
            continue;
        };
        match primary_style {
            None => primary_style = Some((weight, slant)),
            Some((pw, ps)) => {
                let differs =
                    |a: Option<u32>, b: Option<u32>| matches!((a, b), (Some(x), Some(y)) if x != y);
                if differs(pw, weight) || differs(ps, slant) {
                    continue;
                }
            }
        }
        let file = FontFile {
            path: PathBuf::from(path),
            index,
        };
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

/// Runs `fc-match -s` for `family` with a timeout. `None` if fontconfig is unavailable.
fn fc_match_sorted(family: &str) -> Option<Vec<FontFile>> {
    let pattern = escape_fc_family(family);
    if pattern.is_empty() {
        return None;
    }
    let mut child = Command::new("fc-match")
        .arg("-s")
        .arg("--format=%{file}\t%{index}\t%{fontformat}\t%{weight}\t%{slant}\n")
        .arg("--")
        .arg(&pattern)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(256 * 1024).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let out = rx.recv_timeout(FC_MATCH_TIMEOUT);
    if out.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let raw = out.ok()?;
    Some(parse_fc_match_output(&String::from_utf8_lossy(&raw)))
}

/// Vertical metrics of one line of text at a given size, in whole buffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineMetrics {
    /// Distance from the top of the line box to the baseline.
    pub ascent: u32,
    /// Distance from the baseline to the bottom of the line box.
    pub descent: u32,
    /// Height of capital letters above the baseline (for optical centring).
    pub cap_height: u32,
}

impl LineMetrics {
    /// Height of the whole line box (`ascent + descent`).
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.ascent.saturating_add(self.descent)
    }

    /// Baseline that centres capital letters inside a box of `box_h` starting at `top`.
    ///
    /// Centring caps rather than the full line box is what makes a single line of UI text look
    /// vertically centred in a bar or pill (descenders hang below, as they should).
    #[must_use]
    pub const fn centered_baseline(&self, top: u32, box_h: u32) -> u32 {
        top.saturating_add(box_h.saturating_add(self.cap_height) / 2)
    }
}

/// A loaded face: the file bytes plus the shaping tables `harfrust` precomputes.
struct Face {
    data: Arc<[u8]>,
    index: u32,
    label: String,
    shaper: harfrust::ShaperData,
}

impl Face {
    fn load(data: Arc<[u8]>, index: u32, label: String) -> Result<Self, TextError> {
        let bad = |reason: String| TextError::BadFont {
            label: label.clone(),
            reason,
        };
        let font = FontRef::from_index(&data, index).map_err(|e| bad(e.to_string()))?;
        if font.outline_glyphs().format().is_none() {
            return Err(bad("no scalable outlines (bitmap-only font)".to_owned()));
        }
        if font
            .metrics(Size::unscaled(), LocationRef::default())
            .units_per_em
            == 0
        {
            return Err(bad("units_per_em is 0".to_owned()));
        }
        if font.charmap().map('a').is_none() && font.charmap().map('0').is_none() {
            return Err(bad("maps neither 'a' nor '0'".to_owned()));
        }
        let shaper = harfrust::ShaperData::new(&font);
        Ok(Self {
            data,
            index,
            label,
            shaper,
        })
    }

    fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, self.index).ok()
    }
}

/// Cache key for one rasterized glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: u8,
    glyph: u32,
    size_64: u32,
    bin: u8,
}

/// An 8-bit coverage mask positioned relative to the pen point on the baseline.
#[derive(Debug, Clone)]
struct Mask {
    left: i64,
    top: i64,
    width: u32,
    alpha: Vec<u8>,
}

#[derive(Default)]
struct RasterCache {
    glyphs: HashMap<GlyphKey, Option<Arc<Mask>>>,
    hinting: HashMap<(u8, u32), Option<HintingInstance>>,
}

/// Outline-font engine state: the fallback chain and the raster cache.
struct OutlineEngine {
    faces: Vec<Face>,
    cache: Mutex<RasterCache>,
}

/// A glyph placed on a line, in pixels relative to the line origin on the baseline.
#[derive(Debug, Clone, Copy)]
struct Placed {
    face: u8,
    glyph: u32,
    x: f32,
    y: f32,
    /// Its advance.
    advance: f32,
    /// Byte offset of the characters it stands for.
    cluster: usize,
}

enum Engine {
    Outline(OutlineEngine),
    Pixel,
}

/// Lays out and draws single lines of text into `Argb8888` canvases.
///
/// Build one with [`TextRenderer::system`] (fontconfig lookup, cached per family),
/// [`TextRenderer::resolve`] (any [`FontLocator`]), [`TextRenderer::from_font_data`] (bytes in
/// hand, used by tests) or [`TextRenderer::pixel_fallback`]. It is `Send + Sync`; the glyph
/// cache sits behind a mutex.
pub struct TextRenderer {
    engine: Engine,
    description: String,
}

impl std::fmt::Debug for TextRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextRenderer")
            .field("description", &self.description)
            .field("pixel_fallback", &self.is_pixel_fallback())
            .finish_non_exhaustive()
    }
}

/// Pixel-font integer scale that roughly matches an outline font of `size_px`
/// (cap height ≈ 0.7 em, pixel glyph caps are 7 units tall).
fn pixel_scale(size_px: f32) -> u32 {
    let s = (size_px / 9.8).round();
    if s.is_finite() && s >= 1.0 {
        // Bounded by `font_px`'s clamp, so far below u32::MAX.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let v = s.min(64.0) as u32;
        v
    } else {
        1
    }
}

const fn sanitize_size(size_px: f32) -> f32 {
    if size_px.is_finite() {
        size_px.clamp(1.0, 512.0)
    } else {
        13.0
    }
}

/// Rounds a non-negative pixel length up to a whole pixel count.
pub(crate) const fn ceil_px(v: f32) -> u32 {
    let c = v.max(0.0).ceil();
    if c.is_finite() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let out = c.min(1.0e9) as u32;
        out
    } else {
        0
    }
}

fn round_px(v: f32) -> u32 {
    ceil_px((v - 0.5).max(0.0))
}

impl TextRenderer {
    /// The built-in pixel font (uppercase-only bitmap glyphs); the last-resort fallback.
    #[must_use]
    pub fn pixel_fallback() -> Self {
        Self {
            engine: Engine::Pixel,
            description: "built-in pixel font".to_owned(),
        }
    }

    /// Builds a renderer from in-memory font data, primary face first.
    ///
    /// Unusable faces after the first are skipped; at most [`MAX_FACES`] are kept.
    ///
    /// # Errors
    /// [`TextError::NoFaces`] for an empty list, or [`TextError::BadFont`] if the first face
    /// cannot be parsed or has no scalable outlines.
    pub fn from_font_data(faces: Vec<(Arc<[u8]>, u32, String)>) -> Result<Self, TextError> {
        let mut iter = faces.into_iter();
        let (data, index, label) = iter.next().ok_or(TextError::NoFaces)?;
        let mut loaded = vec![Face::load(data, index, label)?];
        for (data, index, label) in iter {
            if loaded.len() >= MAX_FACES {
                break;
            }
            if let Ok(face) = Face::load(data, index, label) {
                loaded.push(face);
            }
        }
        let description = loaded
            .iter()
            .map(|f| f.label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(Self {
            engine: Engine::Outline(OutlineEngine {
                faces: loaded,
                cache: Mutex::new(RasterCache::default()),
            }),
            description,
        })
    }

    /// Resolves `family` with `locator` and loads the first usable faces; falls back to the
    /// pixel font (never fails) when nothing loads.
    #[must_use]
    pub fn resolve(family: &str, locator: &dyn FontLocator) -> Self {
        let mut faces: Vec<(Arc<[u8]>, u32, String)> = Vec::new();
        for file in locator.locate(family) {
            if faces.len() >= MAX_FACES {
                break;
            }
            if faces
                .iter()
                .any(|(_, i, l)| *i == file.index && *l == file.path.display().to_string())
            {
                continue;
            }
            let Some(data) = read_font_file(&file.path) else {
                continue;
            };
            let label = file.path.display().to_string();
            // Validate each candidate on its own so one bad file never hides the rest.
            if Face::load(Arc::clone(&data), file.index, label.clone()).is_ok() {
                faces.push((data, file.index, label));
            }
        }
        Self::from_font_data(faces).unwrap_or_else(|_| Self::pixel_fallback())
    }

    /// The process-wide renderer for `family`, looked up through fontconfig once and cached.
    ///
    /// Logs the chosen font once, or a warning once if the pixel-font fallback had to be used.
    #[must_use]
    pub fn system(family: &str) -> Arc<Self> {
        static CACHE: OnceLock<Mutex<HashMap<String, Arc<TextRenderer>>>> = OnceLock::new();
        let key = family.trim().to_owned();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = cache.lock()
            && let Some(hit) = guard.get(&key)
        {
            return Arc::clone(hit);
        }
        let renderer = Arc::new(Self::resolve(&key, &SystemFontLocator));
        if renderer.is_pixel_fallback() {
            warn!(family = %key, "no usable font found; shell text uses the built-in pixel font");
        } else {
            info!(family = %key, faces = %renderer.description, "loaded shell font");
        }
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 16 {
                guard.clear();
            }
            guard.insert(key, Arc::clone(&renderer));
        }
        renderer
    }

    /// Whether this renderer is the built-in pixel-font fallback.
    #[must_use]
    pub const fn is_pixel_fallback(&self) -> bool {
        matches!(self.engine, Engine::Pixel)
    }

    /// Whether every printable ASCII character has a glyph of its own. The pixel font has none
    /// for lowercase letters.
    #[must_use]
    pub fn shows_ascii(&self) -> bool {
        !self.is_pixel_fallback() && ('!'..='~').all(|ch| self.has_glyph(ch))
    }

    /// Human-readable list of the faces in use (paths or labels), for logs.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Line metrics of the primary face at `size_px`.
    #[must_use]
    pub fn metrics(&self, size_px: f32) -> LineMetrics {
        let size_px = sanitize_size(size_px);
        let pixel = || {
            let s = pixel_scale(size_px);
            LineMetrics {
                ascent: GLYPH_H.saturating_mul(s).saturating_add(s),
                descent: s.saturating_mul(2),
                cap_height: GLYPH_H.saturating_mul(s),
            }
        };
        let Engine::Outline(engine) = &self.engine else {
            return pixel();
        };
        let Some(font) = engine.faces.first().and_then(Face::font) else {
            return pixel();
        };
        let m = font.metrics(Size::new(size_px), LocationRef::default());
        let cap = m.cap_height.filter(|c| *c > 0.0).unwrap_or(m.ascent * 0.7);
        LineMetrics {
            ascent: ceil_px(m.ascent),
            descent: ceil_px(-m.descent),
            cap_height: round_px(cap),
        }
    }

    /// Width of `text` at `size_px`, in whole pixels (rounded up).
    #[must_use]
    pub fn measure(&self, text: &str, size_px: f32) -> u32 {
        let size_px = sanitize_size(size_px);
        match &self.engine {
            Engine::Pixel => text_pixel_width(text, pixel_scale(size_px)),
            Engine::Outline(engine) => ceil_px(engine.layout(text, size_px).1),
        }
    }

    /// Where `text` can be cut and how wide it is up to there: for every group of characters
    /// drawn as a unit, in order, the byte offset of its end and the advance up to it in
    /// pixels. One shaping for the whole text, so finding many line breaks stays cheap.
    #[must_use]
    pub fn advances(&self, text: &str, size_px: f32) -> Vec<(usize, f32)> {
        let size_px = sanitize_size(size_px);
        // `(start, advance)` of each group.
        let mut groups: Vec<(usize, f32)> = match &self.engine {
            Engine::Pixel => {
                let each = text_pixel_width("ab", pixel_scale(size_px))
                    .saturating_sub(text_pixel_width("a", pixel_scale(size_px)));
                // A few dozen pixels.
                #[allow(clippy::cast_precision_loss)]
                let each = each as f32;
                text.char_indices().map(|(at, _)| (at, each)).collect()
            }
            Engine::Outline(engine) => engine
                .layout(text, size_px)
                .0
                .iter()
                .map(|glyph| (glyph.cluster, glyph.advance))
                .collect(),
        };
        // Right-to-left runs come in visual order.
        groups.sort_by_key(|(start, _)| *start);
        groups.dedup_by(|next, group| {
            let same = next.0 == group.0;
            if same {
                group.1 += next.1;
            }
            same
        });
        let ends = groups
            .iter()
            .skip(1)
            .map(|(start, _)| *start)
            .chain(std::iter::once(text.len()));
        let mut x = 0.0;
        let mut out: Vec<(usize, f32)> = ends
            .zip(&groups)
            .map(|(end, (_, advance))| {
                x += advance;
                (end, x)
            })
            .collect();
        if out.is_empty() && !text.is_empty() {
            out.push((text.len(), 0.0));
        }
        out
    }

    /// `text` shortened to fit `max_width` pixels, ending in an ellipsis when cut.
    ///
    /// Uses `…` when the primary face has it, `...` otherwise. Cuts only at character
    /// boundaries; if not even the ellipsis fits, returns an empty string.
    #[must_use]
    pub fn ellipsize(&self, text: &str, size_px: f32, max_width: u32) -> String {
        if self.measure(text, size_px) <= max_width {
            return text.to_owned();
        }
        let ellipsis = if self.has_glyph('\u{2026}') {
            "\u{2026}"
        } else {
            "..."
        };
        let bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        // Binary search for the longest prefix (in chars) that fits with the ellipsis.
        let (mut lo, mut hi) = (0_usize, bounds.len());
        while lo < hi {
            let mid = lo.saturating_add(hi).saturating_add(1) / 2;
            let end = bounds.get(mid).copied().unwrap_or(text.len());
            let candidate = format!("{}{ellipsis}", text.get(..end).unwrap_or("").trim_end());
            if self.measure(&candidate, size_px) <= max_width {
                lo = mid;
            } else {
                hi = mid.saturating_sub(1);
            }
        }
        let end = bounds.get(lo).copied().unwrap_or(text.len());
        let out = format!("{}{ellipsis}", text.get(..end).unwrap_or("").trim_end());
        if self.measure(&out, size_px) <= max_width {
            out
        } else {
            String::new()
        }
    }

    /// The longest tail of `text` (whole characters) that fits in `max_width` pixels; used to
    /// keep the cursor end of an input field visible.
    #[must_use]
    pub fn tail_fitting<'t>(&self, text: &'t str, size_px: f32, max_width: u32) -> &'t str {
        if self.measure(text, size_px) <= max_width {
            return text;
        }
        let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        // Find the smallest start index whose tail fits.
        let (mut lo, mut hi) = (0_usize, starts.len());
        while lo < hi {
            let mid = lo.saturating_add(hi) / 2;
            let start = starts.get(mid).copied().unwrap_or(text.len());
            if self.measure(text.get(start..).unwrap_or(""), size_px) <= max_width {
                hi = mid;
            } else {
                lo = mid.saturating_add(1);
            }
        }
        let start = starts.get(lo).copied().unwrap_or(text.len());
        text.get(start..).unwrap_or("")
    }

    /// Whether any face (or the pixel font, for ASCII) can draw `ch`.
    #[must_use]
    pub fn has_glyph(&self, ch: char) -> bool {
        match &self.engine {
            Engine::Pixel => ch.is_ascii(),
            Engine::Outline(engine) => engine.face_for(ch).is_some(),
        }
    }

    /// Draws `text` with its origin at `x` on the baseline `baseline`, in `color`, and returns
    /// its advance width in pixels. Glyphs are clipped to the canvas.
    pub fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        x: u32,
        baseline: u32,
        text: &str,
        size_px: f32,
        color: Color32,
    ) -> u32 {
        let size_px = sanitize_size(size_px);
        match &self.engine {
            Engine::Pixel => {
                let s = pixel_scale(size_px);
                let top = baseline.saturating_sub(GLYPH_H.saturating_mul(s));
                let (w, h) = (canvas.width(), canvas.height());
                draw_pixel_text(canvas, w, h, x, top, text, s, color);
                text_pixel_width(text, s)
            }
            Engine::Outline(engine) => engine.draw(canvas, x, baseline, text, size_px, color),
        }
    }
}

/// Draws pixel-font text through a [`Canvas`] by rendering into a scratch row band.
#[allow(clippy::too_many_arguments)]
fn draw_pixel_text(
    canvas: &mut Canvas<'_>,
    fb_w: u32,
    fb_h: u32,
    x: u32,
    top: u32,
    text: &str,
    scale: u32,
    color: Color32,
) {
    // The pixel font writes opaque texels straight into a BGRA slice; render it into a scratch
    // buffer the size of the text box, then copy the set texels across.
    let w = text_pixel_width(text, scale).min(fb_w);
    let h = GLYPH_H.saturating_mul(scale).min(fb_h);
    if w == 0 || h == 0 {
        return;
    }
    let len = usize::try_from(u64::from(w) * u64::from(h) * 4).unwrap_or(0);
    let mut scratch = vec![0_u8; len];
    draw_text_bgra(&mut scratch, w, h, 0, 0, text, scale, color);
    for (i, px) in scratch.as_chunks::<4>().0.iter().enumerate() {
        if px.iter().all(|b| *b == 0) {
            continue;
        }
        let Ok(i) = u32::try_from(i) else {
            break;
        };
        let (sx, sy) = (i % w, i / w);
        canvas.blend(
            i64::from(x) + i64::from(sx),
            i64::from(top) + i64::from(sy),
            color,
            255,
        );
    }
}

fn read_font_file(path: &Path) -> Option<Arc<[u8]>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FONT_FILE_BYTES {
        return None;
    }
    std::fs::read(path).ok().map(Arc::from)
}

const fn size_key(size_px: f32) -> u32 {
    ceil_px(size_px.mul_add(64.0, -0.5).max(0.0))
}

impl OutlineEngine {
    /// First face that maps `ch`, as its index in the chain.
    fn face_for(&self, ch: char) -> Option<u8> {
        self.faces.iter().enumerate().find_map(|(i, face)| {
            let font = face.font()?;
            font.charmap().map(ch)?;
            u8::try_from(i).ok()
        })
    }

    /// Splits `text` into `(face, byte range)` runs. Whitespace and characters no face has stay
    /// with the current run (or the primary face), so `.notdef` comes from the primary font.
    fn runs(&self, text: &str) -> Vec<(u8, usize, usize)> {
        let mut runs: Vec<(u8, usize, usize)> = Vec::new();
        for (i, ch) in text.char_indices() {
            let end = i.saturating_add(ch.len_utf8());
            let chosen = if ch.is_whitespace() || ch.is_control() {
                None
            } else {
                self.face_for(ch).or(Some(0))
            };
            match (runs.last_mut(), chosen) {
                (Some(last), None) => last.2 = end,
                (Some(last), Some(face)) if last.0 == face => last.2 = end,
                (_, face) => runs.push((face.unwrap_or(0), i, end)),
            }
        }
        runs
    }

    /// Shapes `text` into placed glyphs and returns them with the total advance in pixels.
    fn layout(&self, text: &str, size_px: f32) -> (Vec<Placed>, f32) {
        #[cfg(test)]
        SHAPED.set(SHAPED.get() + text.len());
        let mut placed = Vec::new();
        let mut pen = 0.0_f32;
        for (face_idx, start, end) in self.runs(text) {
            let Some(face) = self.faces.get(usize::from(face_idx)) else {
                continue;
            };
            let Some(font) = face.font() else {
                continue;
            };
            let Some(run) = text.get(start..end) else {
                continue;
            };
            let upem = f32::from(
                font.metrics(Size::unscaled(), LocationRef::default())
                    .units_per_em,
            );
            if upem <= 0.0 {
                continue;
            }
            let k = size_px / upem;
            let shaper = face.shaper.shaper(&font).build();
            let mut buffer = harfrust::UnicodeBuffer::new();
            buffer.push_str(run);
            buffer.guess_segment_properties();
            // `harfrust` is panic-free on valid input; a hostile font must still not take the
            // shell down, so a panic here just drops this run.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shaper.shape(buffer, harfrust::ShapeOptions::new())
            }));
            let Ok(glyphs) = outcome else {
                continue;
            };
            for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
                #[allow(clippy::cast_precision_loss)]
                let (dx, dy, adv) = (
                    pos.x_offset as f32,
                    pos.y_offset as f32,
                    pos.x_advance as f32,
                );
                placed.push(Placed {
                    face: face_idx,
                    glyph: info.glyph_id,
                    x: dx.mul_add(k, pen),
                    y: -dy * k,
                    advance: adv * k,
                    cluster: usize::try_from(info.cluster)
                        .unwrap_or(usize::MAX)
                        .saturating_add(start),
                });
                pen = adv.mul_add(k, pen);
            }
        }
        (placed, pen.max(0.0))
    }

    fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        x: u32,
        baseline: u32,
        text: &str,
        size_px: f32,
        color: Color32,
    ) -> u32 {
        let (glyphs, advance) = self.layout(text, size_px);
        let Ok(mut cache) = self.cache.lock() else {
            return ceil_px(advance);
        };
        if cache.glyphs.len() > MAX_CACHED_GLYPHS {
            cache.glyphs.clear();
        }
        let size_64 = size_key(size_px);
        for g in glyphs {
            let pos = g.x.max(0.0);
            let whole = pos.floor();
            let mut bin = ((pos - whole) * SUBPIXEL_BINS).round();
            let mut whole_px = whole;
            if bin >= SUBPIXEL_BINS {
                bin = 0.0;
                whole_px += 1.0;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let bin_u8 = bin.clamp(0.0, 3.0) as u8;
            let key = GlyphKey {
                face: g.face,
                glyph: g.glyph,
                size_64,
                bin: bin_u8,
            };
            let cached = cache.glyphs.get(&key).cloned();
            let mask = cached.unwrap_or_else(|| {
                let made = self.rasterize(&mut cache, key, size_px).map(Arc::new);
                cache.glyphs.insert(key, made.clone());
                made
            });
            let Some(mask) = mask else {
                continue;
            };
            let origin_x = i64::from(x) + i64::from(ceil_px(whole_px));
            #[allow(clippy::cast_possible_truncation)]
            let origin_y = i64::from(baseline) + (g.y.round().clamp(-4096.0, 4096.0) as i64);
            blit_mask(canvas, &mask, origin_x, origin_y, color);
        }
        ceil_px(advance)
    }

    /// Rasterizes one glyph into a coverage mask (`None` for empty glyphs such as spaces).
    fn rasterize(&self, cache: &mut RasterCache, key: GlyphKey, size_px: f32) -> Option<Mask> {
        let face = self.faces.get(usize::from(key.face))?;
        let font = face.font()?;
        let outlines = font.outline_glyphs();
        let outline = outlines.get(GlyphId::new(key.glyph))?;
        let size = Size::new(size_px);

        let hinting = cache
            .hinting
            .entry((key.face, key.size_64))
            .or_insert_with(|| {
                HintingInstance::new(
                    &outlines,
                    size,
                    LocationRef::default(),
                    Target::Smooth {
                        mode: SmoothMode::Light,
                        symmetric_rendering: true,
                        preserve_linear_metrics: true,
                    },
                )
                .ok()
            });

        let mut path = kurbo::BezPath::new();
        let mut pen = PathPen {
            path: &mut path,
            x_offset: f64::from(key.bin) / f64::from(SUBPIXEL_BINS),
        };
        let drawn = match hinting.as_ref() {
            Some(instance) => outline.draw(DrawSettings::hinted(instance, false), &mut pen),
            None => outline.draw(
                DrawSettings::unhinted(size, LocationRef::default()),
                &mut pen,
            ),
        };
        if drawn.is_err() {
            // Hinting can fail on odd glyphs; retry unhinted before giving up.
            path = kurbo::BezPath::new();
            let mut pen = PathPen {
                path: &mut path,
                x_offset: f64::from(key.bin) / f64::from(SUBPIXEL_BINS),
            };
            outline
                .draw(
                    DrawSettings::unhinted(size, LocationRef::default()),
                    &mut pen,
                )
                .ok()?;
        }
        rasterize_path(&path)
    }
}

/// Fills `path` (pixels, y down) into a coverage mask with `vello_cpu`.
fn rasterize_path(path: &kurbo::BezPath) -> Option<Mask> {
    let bounds = path.bounding_box();
    if !(bounds.x0.is_finite()
        && bounds.y0.is_finite()
        && bounds.x1.is_finite()
        && bounds.y1.is_finite())
    {
        return None;
    }
    let (x0, y0) = (bounds.x0.floor(), bounds.y0.floor());
    let (x1, y1) = (bounds.x1.ceil(), bounds.y1.ceil());
    let (w, h) = (x1 - x0, y1 - y0);
    if w < 1.0 || h < 1.0 || w > MAX_MASK_EDGE || h > MAX_MASK_EDGE {
        return None;
    }
    // Bounded to 1..=1024 just above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (w16, h16) = (w as u16, h as u16);
    let mut ctx = vello_cpu::RenderContext::new(w16, h16);
    ctx.set_transform(kurbo::Affine::translate((-x0, -y0)));
    ctx.set_paint(vello_cpu::color::OpaqueColor::<vello_cpu::color::Srgb>::WHITE);
    ctx.fill_path(path);
    let mut pixmap = vello_cpu::Pixmap::new(w16, h16);
    let mut resources = vello_cpu::Resources::new();
    ctx.render(&mut pixmap, &mut resources);
    let alpha: Vec<u8> = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[3])
        .collect();
    if alpha.iter().all(|a| *a == 0) {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let (left, top) = (x0 as i64, y0 as i64);
    Some(Mask {
        left,
        top,
        width: u32::from(w16),
        alpha,
    })
}

fn blit_mask(canvas: &mut Canvas<'_>, mask: &Mask, origin_x: i64, origin_y: i64, color: Color32) {
    let width = usize::try_from(mask.width).unwrap_or(0).max(1);
    for (i, a) in mask.alpha.iter().enumerate() {
        if *a == 0 {
            continue;
        }
        let (Ok(col), Ok(row)) = (i64::try_from(i % width), i64::try_from(i / width)) else {
            break;
        };
        canvas.blend(
            origin_x + mask.left + col,
            origin_y + mask.top + row,
            color,
            *a,
        );
    }
}

/// Collects a `skrifa` outline (y up) into a `kurbo` path (y down), shifted by `x_offset`.
struct PathPen<'a> {
    path: &'a mut kurbo::BezPath,
    x_offset: f64,
}

impl PathPen<'_> {
    fn pt(&self, x: f32, y: f32) -> kurbo::Point {
        kurbo::Point::new(f64::from(x) + self.x_offset, -f64::from(y))
    }
}

impl OutlinePen for PathPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.path.move_to(p);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.path.line_to(p);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (c, p) = (self.pt(cx0, cy0), self.pt(x, y));
        self.path.quad_to(c, p);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (c0, c1, p) = (self.pt(cx0, cy0), self.pt(cx1, cy1), self.pt(x, y));
        self.path.curve_to(c0, c1, p);
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// The bundled Noto Sans test subset (`tests/fonts/`), for unit tests across the crate.
#[cfg(test)]
pub(crate) const TEST_FONT: &[u8] = include_bytes!("../tests/fonts/NotoSans-TestSubset.ttf");

/// A renderer over the bundled test font, so tests never depend on host fonts.
///
/// # Errors
/// Only if the bundled font failed to parse (a broken checkout).
#[cfg(test)]
pub(crate) fn test_renderer() -> Result<TextRenderer, TextError> {
    TextRenderer::from_font_data(vec![(Arc::from(TEST_FONT), 0, "test subset".to_owned())])
}

#[cfg(test)]
thread_local! {
    /// Bytes of text this thread has shaped: the cost of laying text out, without a clock.
    pub(crate) static SHAPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const FG: Color32 = Color32::from_rgb(0xe6, 0xeb, 0xe4);
    const BG: Color32 = Color32::from_rgb(0x1c, 0x20, 0x1d);

    struct NoFonts;
    impl FontLocator for NoFonts {
        fn locate(&self, _: &str) -> Vec<FontFile> {
            Vec::new()
        }
    }

    struct Files(Vec<FontFile>);
    impl FontLocator for Files {
        fn locate(&self, _: &str) -> Vec<FontFile> {
            self.0.clone()
        }
    }

    fn render(text: &TextRenderer, s: &str, size: f32) -> (Vec<u8>, u32, u32) {
        let (w, h) = (400_u32, 60_u32);
        let mut buf = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        let mut canvas = Canvas::new(&mut buf, w, h);
        canvas.fill_rect(0, 0, w, h, BG);
        let m = text.metrics(size);
        let baseline = m.centered_baseline(0, h);
        text.draw(&mut canvas, 4, baseline, s, size, FG);
        (buf, w, h)
    }

    fn test_font_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fonts/NotoSans-TestSubset.ttf")
    }

    #[test]
    fn width_grows_with_text_and_is_proportional() -> TestResult {
        let t = test_renderer()?;
        let a = t.measure("Trellis", 16.0);
        let b = t.measure("Trellis Desktop", 16.0);
        assert!(a > 0 && b > a, "{a} then {b}");
        assert_eq!(t.measure("", 16.0), 0);
        assert!(
            t.measure("Trellis", 32.0) > a.saturating_mul(3) / 2,
            "size scales width"
        );
        // Proportional: an `i` is much narrower than an `M`.
        assert!(t.measure("iiiiiiii", 16.0) * 2 < t.measure("MMMMMMMM", 16.0));
        Ok(())
    }

    #[test]
    fn kerning_tightens_known_pairs() -> TestResult {
        let t = test_renderer()?;
        // GPOS kerning pulls `A` and `V` together: the pair is narrower than its glyphs apart.
        let pair = t.measure("AV", 64.0);
        let apart = t.measure("A", 64.0) + t.measure("V", 64.0);
        assert!(pair < apart, "AV {pair} vs A+V {apart}");
        Ok(())
    }

    #[test]
    fn ellipsize_fits_the_width_and_keeps_short_text() -> TestResult {
        let t = test_renderer()?;
        let title = "A rather long window title that will not fit";
        assert_eq!(t.ellipsize("Short", 16.0, 400), "Short");
        for max in [30_u32, 80, 150, 250] {
            let cut = t.ellipsize(title, 16.0, max);
            assert!(t.measure(&cut, 16.0) <= max, "{cut:?} fits {max}");
            assert!(cut.ends_with('\u{2026}'), "{cut:?} ends with an ellipsis");
            assert!(title.starts_with(cut.trim_end_matches('\u{2026}')));
        }
        assert_eq!(t.ellipsize(title, 16.0, 2), "", "nothing fits");
        // Multi-byte characters are never split.
        let cut = t.ellipsize("héllo wörld ÿes ñ", 16.0, 60);
        assert!(cut.is_char_boundary(cut.len()));
        Ok(())
    }

    #[test]
    fn tail_fitting_keeps_the_end_visible() -> TestResult {
        let t = test_renderer()?;
        let text = "the quick brown fox jumps over the lazy dog";
        let tail = t.tail_fitting(text, 16.0, 90);
        assert!(text.ends_with(tail) && !tail.is_empty() && tail.len() < text.len());
        assert!(t.measure(tail, 16.0) <= 90);
        // One more character would not fit.
        let longer_start = text.len() - tail.len() - 1;
        assert!(t.measure(text.get(longer_start..).unwrap_or(""), 16.0) > 90);
        assert_eq!(t.tail_fitting("ok", 16.0, 90), "ok");
        assert_eq!(t.tail_fitting("ok", 16.0, 0), "");
        Ok(())
    }

    #[test]
    fn mixed_case_is_preserved() -> TestResult {
        let t = test_renderer()?;
        let (lower, _, _) = render(&t, "trellis", 24.0);
        let (upper, _, _) = render(&t, "TRELLIS", 24.0);
        assert_ne!(lower, upper, "lowercase must not be drawn as uppercase");
        assert_ne!(t.measure("trellis", 24.0), t.measure("TRELLIS", 24.0));
        // Apostrophes and quotes are real glyphs, not boxes.
        assert!(t.has_glyph('\''), "apostrophe");
        assert!(t.has_glyph('\u{2019}'), "right single quote");
        Ok(())
    }

    #[test]
    fn rendering_is_anti_aliased_in_the_requested_colour() -> TestResult {
        let t = test_renderer()?;
        let (buf, _, _) = render(&t, "Hello, world", 20.0);
        let px = buf.as_chunks::<4>().0;
        let fg = [FG.b(), FG.g(), FG.r(), FG.a()];
        let bg = [BG.b(), BG.g(), BG.r(), BG.a()];
        assert!(px.contains(&fg), "solid stems reach the full text colour");
        let between = px.iter().filter(|p| **p != fg && **p != bg).count();
        assert!(
            between > 20,
            "edges have intermediate (anti-aliased) values: {between}"
        );
        // Every blended pixel lies between background and foreground on each channel.
        for p in px {
            for c in 0..3 {
                let (v, lo, hi) = (
                    p.get(c).copied().unwrap_or(0),
                    bg.get(c).copied().unwrap_or(0),
                    fg.get(c).copied().unwrap_or(0),
                );
                assert!(v >= lo.min(hi) && v <= lo.max(hi), "channel {c} = {v}");
            }
            assert_eq!(p.get(3), Some(&255), "opaque canvas stays opaque");
        }
        Ok(())
    }

    #[test]
    fn text_is_drawn_at_the_requested_size_not_upscaled() -> TestResult {
        let t = test_renderer()?;
        let m1 = t.metrics(font_px(11.0, 1));
        let m2 = t.metrics(font_px(11.0, 2));
        assert!(m2.cap_height >= m1.cap_height * 2 - 1 && m2.cap_height <= m1.cap_height * 2 + 1);
        // At scale 2 the strokes still have soft edges (a 2× nearest-neighbour upscale would
        // only repeat each value in 2×2 blocks); count distinct grey levels.
        let (buf, _, _) = render(&t, "Workspace", font_px(11.0, 2));
        let mut levels: Vec<u8> = buf.as_chunks::<4>().0.iter().map(|p| p[2]).collect();
        levels.sort_unstable();
        levels.dedup();
        assert!(levels.len() > 12, "{} grey levels", levels.len());
        Ok(())
    }

    #[test]
    fn fallback_to_pixel_font_when_nothing_loads() -> TestResult {
        let none = TextRenderer::resolve("Nope", &NoFonts);
        assert!(none.is_pixel_fallback());

        let dir = std::env::temp_dir().join(format!("trellis-text-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let junk = dir.join("junk.ttf");
        std::fs::write(&junk, b"definitely not a font")?;
        let bad = TextRenderer::resolve(
            "Junk",
            &Files(vec![
                FontFile {
                    path: junk.clone(),
                    index: 0,
                },
                FontFile {
                    path: dir.join("missing.ttf"),
                    index: 0,
                },
            ]),
        );
        assert!(bad.is_pixel_fallback(), "junk and missing files fall back");

        // A junk file before a good one is skipped, not fatal.
        let good = TextRenderer::resolve(
            "Mixed",
            &Files(vec![
                FontFile {
                    path: junk,
                    index: 0,
                },
                FontFile {
                    path: test_font_path(),
                    index: 0,
                },
            ]),
        );
        assert!(!good.is_pixel_fallback());
        let _ = std::fs::remove_dir_all(&dir);

        // The fallback still draws something, in the requested colour.
        let (buf, _, _) = render(&none, "Hi", 20.0);
        assert!(
            buf.as_chunks::<4>()
                .0
                .contains(&[FG.b(), FG.g(), FG.r(), FG.a()])
        );
        assert!(none.measure("Hi", 20.0) > 0);
        assert!(none.ellipsize("Hello world", 20.0, 40).len() < 11);
        assert_eq!(
            TextRenderer::from_font_data(Vec::new()).map(|_| ()),
            Err(TextError::NoFaces)
        );
        Ok(())
    }

    #[test]
    fn fallback_faces_fill_missing_glyphs() -> TestResult {
        // The subset has no Greek; with a second face that also lacks it the primary's
        // `.notdef` is used, and the run splitting never panics on mixed input.
        let data: Arc<[u8]> = Arc::from(TEST_FONT);
        let t = TextRenderer::from_font_data(vec![
            (Arc::clone(&data), 0, "a".to_owned()),
            (Arc::from(&b"junk"[..]), 0, "junk".to_owned()),
            (data, 0, "b".to_owned()),
        ])?;
        assert_eq!(t.description(), "a, b", "the unusable face is skipped");
        assert!(!t.has_glyph('λ'));
        assert!(
            t.measure("aλb", 16.0) > t.measure("ab", 16.0),
            ".notdef has width"
        );
        Ok(())
    }

    #[test]
    fn fc_match_output_parsing_and_escaping() {
        let out = "/usr/share/fonts/a.ttf\t0\tTrueType\n\
                   /usr/share/fonts/b.otb\t0\tPCF\n\
                   relative.ttf\t0\tTrueType\n\
                   /usr/share/fonts/c.ttc\t2\tCFF\n\
                   /usr/share/fonts/a.ttf\t0\tTrueType\n\
                   /usr/share/fonts/d.ttf\tx\tTrueType\n\
                   garbage\n";
        let files = parse_fc_match_output(out);
        assert_eq!(
            files,
            vec![
                FontFile {
                    path: PathBuf::from("/usr/share/fonts/a.ttf"),
                    index: 0
                },
                FontFile {
                    path: PathBuf::from("/usr/share/fonts/c.ttc"),
                    index: 2
                },
            ]
        );
        let styled = "/f/Noto.ttf\t0\tTrueType\t80\t0\n\
                      /f/DejaVu.ttf\t0\tTrueType\t80\t0\n\
                      /f/DejaVu-Bold.ttf\t0\tTrueType\t200\t0\n\
                      /f/DejaVu-Oblique.ttf\t0\tTrueType\t80\t110\n\
                      /f/Unknown.ttf\t0\tTrueType\n";
        let names: Vec<PathBuf> = parse_fc_match_output(styled)
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(
            names,
            vec![
                PathBuf::from("/f/Noto.ttf"),
                PathBuf::from("/f/DejaVu.ttf"),
                PathBuf::from("/f/Unknown.ttf"),
            ],
            "bold and oblique fallbacks are dropped; unknown style is kept"
        );
        assert_eq!(escape_fc_family(" Noto Sans "), "Noto Sans");
        assert_eq!(escape_fc_family("A:b,c-d\\e"), "A\\:b\\,c\\-d\\\\e");
        assert_eq!(escape_fc_family("x\ny"), "xy");
    }

    #[test]
    fn point_sizes_convert_at_96_dpi_times_scale() {
        assert!((font_px(12.0, 1) - 16.0).abs() < 1e-4);
        assert!((font_px(12.0, 2) - 32.0).abs() < 1e-4);
        let default_px = 13.0 * PX_PER_PT;
        assert!((font_px(f32::NAN, 1) - default_px).abs() < 1e-4);
        assert!(
            (font_px(12.0, 0) - 16.0).abs() < 1e-4,
            "scale 0 is treated as 1"
        );
        assert!(font_px(1.0e9, 4) <= 512.0);
    }

    #[test]
    fn degenerate_inputs_never_panic() -> TestResult {
        let t = test_renderer()?;
        let mut empty: [u8; 0] = [];
        let mut c = Canvas::new(&mut empty, 0, 0);
        assert!(t.draw(&mut c, 0, 0, "text", 16.0, FG) > 0);
        let mut tiny = [0_u8; 16];
        let mut c = Canvas::new(&mut tiny, 2, 2);
        let _ = t.draw(&mut c, u32::MAX, u32::MAX, "text", f32::NAN, FG);
        let _ = t.draw(&mut c, 0, 1, "\u{0}\u{200d}\t", 1.0e9, FG);
        assert_eq!(t.measure("x", f32::INFINITY), t.measure("x", 13.0));
        Ok(())
    }

    #[test]
    fn advances_end_where_measuring_ends() -> Result<(), TextError> {
        for face in [test_renderer()?, TextRenderer::pixel_fallback()] {
            assert_eq!(face.advances("", 16.0), []);
            let text = "Wide \u{e9}t\u{e9} text, twice";
            let advances = face.advances(text, 16.0);
            assert_eq!(advances.len(), text.chars().count());
            assert_eq!(advances.last().map(|a| a.0), Some(text.len()));
            for (end, x) in &advances {
                let measured = face.measure(text.get(..*end).unwrap_or("?"), 16.0);
                // Kerning with the next letter, rounding, and the pixel font's last gap.
                assert!(ceil_px(*x).abs_diff(measured) <= 2, "{end}: {x} {measured}");
            }
            assert!(advances.is_sorted_by(|a, b| a.0 < b.0 && a.1 <= b.1));
        }
        Ok(())
    }
}
