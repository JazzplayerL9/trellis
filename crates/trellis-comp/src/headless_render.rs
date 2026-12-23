//! Deterministic headless RGBA framebuffer & PNG renderer for visual self-testing and
//! documentation previews.
//!
//! Renders a complete Trellis Desktop frame—status bar (1–9 tags, active layout symbol,
//! focused title, Privacy Blackout badge, AI Status pill, clock), tiled windows at the
//! exact [`trellis_proto::Rect`] coordinates computed by [`crate::CompositorCore`],
//! `dwl`-style focused/unfocused borders, and the compositor-drawn Privacy Blackout border
//! frame—into an in-memory RGBA buffer or PNG file without requiring a GPU or physical monitor.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use trellis_proto::config::{BarEdge, BarModule, RgbaColor};
use trellis_proto::{AiProviderMode, OutputState, Rect, StateSnapshot, VoiceState};

/// Simple 5×7 uppercase/ASCII pixel font glyph width for deterministic headless UI previews.
const GLYPH_W: u32 = 5;

/// Horizontal starting offset (logical px) for tag pill 1 in the built-in status bar.
const BAR_TAG_START_X: i32 = 12;
/// Left padding offset from `cursor_x` for each tag pill rectangle.
const BAR_TAG_PILL_PAD_X: i32 = 3;
/// Width (logical px) of each clickable tag pill (`1..=9`).
const BAR_TAG_PILL_WIDTH: u32 = 22;
/// Horizontal pitch (logical px) between consecutive tag pills.
const BAR_TAG_PITCH: i32 = 26;

/// Hit-tests logical pointer coordinates `(x, y)` against the built-in status bar's `1..=9`
/// tag pills, returning the clicked tag number (`1..=9`) if hit.
#[must_use]
pub fn hit_test_bar_tag(
    x: f64,
    y: f64,
    bar_edge: BarEdge,
    bar_h: u32,
    output_h: u32,
) -> Option<u8> {
    if bar_h == 0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let bar_y = match bar_edge {
        BarEdge::Top => 0_u32,
        BarEdge::Bottom => output_h.saturating_sub(bar_h),
    };
    let y0 = f64::from(bar_y);
    let y1 = y0 + f64::from(bar_h);
    if y < y0 || y >= y1 {
        return None;
    }

    for tag in 1..=9_u8 {
        let cursor_x =
            BAR_TAG_START_X.saturating_add(i32::from(tag - 1).saturating_mul(BAR_TAG_PITCH));
        let pill_x0 = f64::from(cursor_x.saturating_sub(BAR_TAG_PILL_PAD_X));
        let pill_x1 = pill_x0 + f64::from(BAR_TAG_PILL_WIDTH);
        if x >= pill_x0 && x < pill_x1 {
            return Some(tag);
        }
    }
    None
}

/// Porter-Duff `source-over` compositing for Wayland premultiplied RGBA8 pixels.
#[inline]
fn blend_premul_over(dst: &mut [u8; 4], src: [u8; 4]) {
    let a = src[3];
    if a == 0 {
        return;
    }
    if a == 255 {
        *dst = src;
        return;
    }
    let inv_a = u16::from(255_u8.saturating_sub(a));
    for (d, s) in dst.iter_mut().take(3).zip(src.into_iter().take(3)) {
        let blended = u16::from(s)
            .saturating_add((u16::from(*d).saturating_mul(inv_a) + 127) / 255)
            .min(255);
        *d = u8::try_from(blended).unwrap_or(255);
    }
    dst[3] = 255;
}

/// In-memory RGBA8 framebuffer rendered directly from a Trellis [`StateSnapshot`].
#[derive(Debug, Clone)]
pub struct Framebuffer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Framebuffer {
    /// Largest framebuffer side in pixels (16K).
    pub const MAX_SIDE: u32 = 16_384;

    /// Creates a new solid-colored RGBA8 framebuffer.
    ///
    /// Each side is clamped to [`Self::MAX_SIDE`] so a bogus geometry can never trigger a
    /// capacity-overflow panic or a multi-gigabyte allocation.
    #[must_use]
    pub fn new(width: u32, height: u32, clear: RgbaColor) -> Self {
        let width = width.min(Self::MAX_SIDE);
        let height = height.min(Self::MAX_SIDE);
        let pixel_count = usize::try_from(width)
            .unwrap_or(0)
            .saturating_mul(usize::try_from(height).unwrap_or(0));
        let mut pixels = Vec::with_capacity(pixel_count.saturating_mul(4));
        for _ in 0..pixel_count {
            pixels.extend_from_slice(&[clear.r, clear.g, clear.b, clear.a]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Paints the whole framebuffer opaque black.
    ///
    /// Used while `ext-session-lock-v1` is engaged so nothing but the lock client's own surface
    /// can ever appear on screen, even before it commits its first buffer or if it crashes.
    pub fn blank_for_session_lock(&mut self) {
        self.fill_rect(
            Rect {
                x: 0,
                y: 0,
                width: self.width(),
                height: self.height(),
            },
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
        );
    }

    /// Returns framebuffer width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns framebuffer height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the raw RGBA8 byte slice (`width * height * 4`).
    #[must_use]
    pub fn as_rgba(&self) -> &[u8] {
        &self.pixels
    }

    /// Samples a single pixel at `(x, y)` if inside bounds.
    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> Option<RgbaColor> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (usize::try_from(y)
            .ok()?
            .saturating_mul(usize::try_from(self.width).ok()?))
        .saturating_add(usize::try_from(x).ok()?)
        .saturating_mul(4);
        Some(RgbaColor {
            r: *self.pixels.get(idx)?,
            g: *self.pixels.get(idx + 1)?,
            b: *self.pixels.get(idx + 2)?,
            a: *self.pixels.get(idx + 3)?,
        })
    }

    /// Returns an integer-upscaled copy of this framebuffer (`scale = 2` doubles width and
    /// height with crisp nearest-neighbor pixels for `HiDPI` displays).
    #[must_use]
    pub fn upscale_integer(&self, scale: u32) -> Self {
        let s = scale.max(1);
        if s == 1 {
            return self.clone();
        }
        let out_w = self.width.saturating_mul(s);
        let out_h = self.height.saturating_mul(s);
        let s_usize = usize::try_from(s).unwrap_or(1);
        let src_row_bytes = usize::try_from(self.width).unwrap_or(0).saturating_mul(4);
        let dst_row_bytes = usize::try_from(out_w).unwrap_or(0).saturating_mul(4);
        let mut pixels =
            Vec::with_capacity(dst_row_bytes.saturating_mul(usize::try_from(out_h).unwrap_or(0)));
        let mut scaled_row = Vec::with_capacity(dst_row_bytes);

        if src_row_bytes > 0 {
            for src_row in self.pixels.chunks_exact(src_row_bytes) {
                scaled_row.clear();
                let (src_pixels, _) = src_row.as_chunks::<4>();
                for px in src_pixels {
                    for _ in 0..s_usize {
                        scaled_row.extend_from_slice(px);
                    }
                }
                for _ in 0..s_usize {
                    pixels.extend_from_slice(&scaled_row);
                }
            }
        }

        Self {
            width: out_w,
            height: out_h,
            pixels,
        }
    }

    /// Blits an RGBA8 source image onto this framebuffer at `(dst_x, dst_y)`, clipping safely
    /// to framebuffer bounds.
    pub fn blit_rgba(&mut self, dst_x: i32, dst_y: i32, src_w: u32, src_h: u32, src_rgba: &[u8]) {
        self.blit_rgba_clipped(
            dst_x,
            dst_y,
            src_w,
            src_h,
            src_rgba,
            Rect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
        );
    }

    /// Blits a premultiplied RGBA8 source image onto this framebuffer at `(dst_x, dst_y)`,
    /// strictly clipped to `clip` (intersected with framebuffer bounds) and alpha-blended.
    pub fn blit_rgba_clipped(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        src_rgba: &[u8],
        clip: Rect,
    ) {
        let fb_w = i64::from(self.width);
        let fb_h = i64::from(self.height);
        let min_col = i64::from(clip.x).max(0);
        let min_row = i64::from(clip.y).max(0);
        let max_col = (i64::from(clip.x) + i64::from(clip.width)).min(fb_w);
        let max_row = (i64::from(clip.y) + i64::from(clip.height)).min(fb_h);
        if min_col >= max_col || min_row >= max_row {
            return;
        }

        let src_w_i64 = i64::from(src_w);
        let origin_x = i64::from(dst_x);
        let origin_y = i64::from(dst_y);

        let clip_x0 = origin_x.max(min_col);
        let clip_x1 = (origin_x + src_w_i64).min(max_col);
        if clip_x0 >= clip_x1 {
            return;
        }
        let Ok(src_col_start) = usize::try_from(clip_x0 - origin_x) else {
            return;
        };
        let Ok(dst_col_start) = usize::try_from(clip_x0) else {
            return;
        };
        let Ok(copy_cols) = usize::try_from(clip_x1 - clip_x0) else {
            return;
        };
        let Ok(src_stride) = usize::try_from(src_w).map(|w| w.saturating_mul(4)) else {
            return;
        };
        let Ok(dst_stride) = usize::try_from(self.width).map(|w| w.saturating_mul(4)) else {
            return;
        };
        let copy_bytes = copy_cols.saturating_mul(4);

        for src_row in 0..src_h {
            let target_row = origin_y + i64::from(src_row);
            if target_row < min_row || target_row >= max_row {
                continue;
            }
            let (Ok(dst_row), Ok(src_row_u)) =
                (usize::try_from(target_row), usize::try_from(src_row))
            else {
                continue;
            };
            let src_off = src_row_u
                .saturating_mul(src_stride)
                .saturating_add(src_col_start.saturating_mul(4));
            let dst_off = dst_row
                .saturating_mul(dst_stride)
                .saturating_add(dst_col_start.saturating_mul(4));
            let (Some(src_slice), Some(dst_slice)) = (
                src_rgba.get(src_off..src_off.saturating_add(copy_bytes)),
                self.pixels
                    .get_mut(dst_off..dst_off.saturating_add(copy_bytes)),
            ) else {
                continue;
            };
            let (src_pxs, _) = src_slice.as_chunks::<4>();
            let (dst_pxs, _) = dst_slice.as_chunks_mut::<4>();
            for (spx, dpx) in src_pxs.iter().zip(dst_pxs.iter_mut()) {
                blend_premul_over(dpx, *spx);
            }
        }
    }

    /// Blits an RGBA8 source image onto this framebuffer at `(dst_x, dst_y)` with integer
    /// pixel scaling `scale` (`1` = native 1:1 Retina blit; `2` = crisp 2× nearest-neighbor).
    pub fn blit_rgba_scaled(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        src_rgba: &[u8],
        scale: u32,
    ) {
        self.blit_rgba_scaled_clipped(
            dst_x,
            dst_y,
            src_w,
            src_h,
            src_rgba,
            scale,
            Rect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
        );
    }

    /// Blits a premultiplied RGBA8 source image onto this framebuffer with integer scaling
    /// `scale`, strictly clipped to `clip` and alpha-blended so CSD drop shadows never spill
    /// into neighboring tiled windows.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgba_scaled_clipped(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        src_rgba: &[u8],
        scale: u32,
        clip: Rect,
    ) {
        let factor = scale.max(1);
        if factor == 1 {
            self.blit_rgba_clipped(dst_x, dst_y, src_w, src_h, src_rgba, clip);
            return;
        }
        let factor_i64 = i64::from(factor);
        let fb_w = i64::from(self.width);
        let fb_h = i64::from(self.height);
        let min_col = i64::from(clip.x).max(0);
        let min_row = i64::from(clip.y).max(0);
        let max_col = (i64::from(clip.x) + i64::from(clip.width)).min(fb_w);
        let max_row = (i64::from(clip.y) + i64::from(clip.height)).min(fb_h);
        if min_col >= max_col || min_row >= max_row {
            return;
        }
        for src_row in 0..src_h {
            let base_y = i64::from(dst_y) + i64::from(src_row) * factor_i64;
            if base_y + factor_i64 <= min_row || base_y >= max_row {
                continue;
            }
            for src_col in 0..src_w {
                let base_x = i64::from(dst_x) + i64::from(src_col) * factor_i64;
                if base_x + factor_i64 <= min_col || base_x >= max_col {
                    continue;
                }
                let src_idx = usize::try_from(src_row)
                    .unwrap_or(0)
                    .saturating_mul(usize::try_from(src_w).unwrap_or(0))
                    .saturating_add(usize::try_from(src_col).unwrap_or(0))
                    .saturating_mul(4);
                let Some(&[red, green, blue, alpha]) = src_rgba.get(src_idx..src_idx + 4) else {
                    continue;
                };
                if alpha == 0 {
                    continue;
                }
                let y0 = base_y.max(min_row);
                let y1 = (base_y + factor_i64).min(max_row);
                let x0 = base_x.max(min_col);
                let x1 = (base_x + factor_i64).min(max_col);
                for py in y0..y1 {
                    let Ok(uy) = usize::try_from(py) else {
                        continue;
                    };
                    for px in x0..x1 {
                        let Ok(ux) = usize::try_from(px) else {
                            continue;
                        };
                        let idx = uy
                            .saturating_mul(usize::try_from(self.width).unwrap_or(0))
                            .saturating_add(ux)
                            .saturating_mul(4);
                        if let Some(dpx) = self.pixels.get_mut(idx..idx + 4)
                            && let Ok(arr) = <&mut [u8; 4]>::try_from(dpx)
                        {
                            blend_premul_over(arr, [red, green, blue, alpha]);
                        }
                    }
                }
            }
        }
    }

    /// Draws a crisp, high-contrast pointer cursor arrow anchored at hotspot `(x, y)` with
    /// integer pixel scaling `scale` (`2` for 1080p, `3` for HiDPI/1440p+).
    pub fn draw_cursor(&mut self, x: i32, y: i32, scale: u32) {
        // 12x16 arrow bitmap: '#' = dark outline, 'W' = crisp white fill, '.' = transparent.
        const CURSOR: [&str; 16] = [
            "#...........",
            "##..........",
            "#W#.........",
            "#WW#........",
            "#WWW#.......",
            "#WWWW#......",
            "#WWWWW#.....",
            "#WWWWWW#....",
            "#WWWWWWW#...",
            "#WWWWWWWW#..",
            "#WWWWW#####.",
            "#WW#WW#.....",
            "#W#.#WW#....",
            "##..#WW#....",
            "#....#WW#...",
            "......##....",
        ];
        let s = i32::try_from(scale.max(1)).unwrap_or(2);
        let outline = RgbaColor {
            r: 15,
            g: 18,
            b: 22,
            a: 255,
        };
        let fill = RgbaColor {
            r: 245,
            g: 248,
            b: 252,
            a: 255,
        };
        for (row_idx, row) in CURSOR.iter().enumerate() {
            let Ok(row_i32) = i32::try_from(row_idx) else {
                continue;
            };
            for (col_idx, ch) in row.bytes().enumerate() {
                let color = match ch {
                    b'#' => outline,
                    b'W' => fill,
                    _ => continue,
                };
                let Ok(col_i32) = i32::try_from(col_idx) else {
                    continue;
                };
                let base_x = x.saturating_add(col_i32.saturating_mul(s));
                let base_y = y.saturating_add(row_i32.saturating_mul(s));
                for sub_y in 0..s {
                    let Ok(py_u) = u32::try_from(base_y.saturating_add(sub_y)) else {
                        continue;
                    };
                    for sub_x in 0..s {
                        if let Ok(px_u) = u32::try_from(base_x.saturating_add(sub_x)) {
                            self.set_pixel(px_u, py_u, color);
                        }
                    }
                }
            }
        }
    }

    /// Writes a single pixel with bounds checking.
    pub fn set_pixel(&mut self, x: u32, y: u32, color: RgbaColor) {
        if x >= self.width || y >= self.height {
            return;
        }
        let (Ok(ux), Ok(uy), Ok(uw)) = (
            usize::try_from(x),
            usize::try_from(y),
            usize::try_from(self.width),
        ) else {
            return;
        };
        let idx = uy.saturating_mul(uw).saturating_add(ux).saturating_mul(4);
        if let Some(slice) = self.pixels.get_mut(idx..idx + 4) {
            slice.copy_from_slice(&[color.r, color.g, color.b, color.a]);
        }
    }

    /// Fills a logical rectangle clipped to framebuffer bounds.
    pub fn fill_rect(&mut self, rect: Rect, color: RgbaColor) {
        let x0 = u32::try_from(rect.x.max(0)).unwrap_or(0);
        let y0 = u32::try_from(rect.y.max(0)).unwrap_or(0);
        let x1 = x0.saturating_add(rect.width).min(self.width);
        let y1 = y0.saturating_add(rect.height).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                self.set_pixel(x, y, color);
            }
        }
    }

    /// Draws an inner rectangle border of thickness `px` clipped to framebuffer bounds.
    pub fn stroke_rect(&mut self, rect: Rect, thickness: u32, color: RgbaColor) {
        if thickness == 0 || rect.width == 0 || rect.height == 0 {
            return;
        }
        let t = thickness.min(rect.width / 2).min(rect.height / 2).max(1);
        // Top
        self.fill_rect(
            Rect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: t,
            },
            color,
        );
        // Bottom
        let bottom_y = rect
            .y
            .saturating_add(i32::try_from(rect.height.saturating_sub(t)).unwrap_or(0));
        self.fill_rect(
            Rect {
                x: rect.x,
                y: bottom_y,
                width: rect.width,
                height: t,
            },
            color,
        );
        // Left
        self.fill_rect(
            Rect {
                x: rect.x,
                y: rect.y,
                width: t,
                height: rect.height,
            },
            color,
        );
        // Right
        let right_x = rect
            .x
            .saturating_add(i32::try_from(rect.width.saturating_sub(t)).unwrap_or(0));
        self.fill_rect(
            Rect {
                x: right_x,
                y: rect.y,
                width: t,
                height: rect.height,
            },
            color,
        );
    }

    /// Draws crisp pixel text at `(x, y)` with integer scale factor `scale`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: u32, color: RgbaColor) {
        let scale = scale.max(1);
        let mut cursor_x = x;
        let advance = i32::try_from((GLYPH_W + 1).saturating_mul(scale)).unwrap_or(6);
        for ch in text.chars() {
            let rows = glyph_5x7(ch);
            for (row_idx, &bits) in rows.iter().enumerate() {
                for col in 0..GLYPH_W {
                    if (bits & (1_u8 << (GLYPH_W - 1 - col))) != 0 {
                        let px = cursor_x
                            .saturating_add(i32::try_from(col.saturating_mul(scale)).unwrap_or(0));
                        let py = y.saturating_add(
                            i32::try_from(
                                u32::try_from(row_idx).unwrap_or(0).saturating_mul(scale),
                            )
                            .unwrap_or(0),
                        );
                        self.fill_rect(
                            Rect {
                                x: px,
                                y: py,
                                width: scale,
                                height: scale,
                            },
                            color,
                        );
                    }
                }
            }
            cursor_x = cursor_x.saturating_add(advance);
        }
    }

    /// Encodes the framebuffer as an RGBA8 PNG file at `path`.
    ///
    /// # Errors
    /// Returns an I/O or PNG encoding error if the file cannot be created or written.
    pub fn write_png(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(path)?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut png_writer = encoder
            .write_header()
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        png_writer
            .write_image_data(&self.pixels)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        Ok(())
    }
}

struct Palette {
    bg: RgbaColor,
    fg: RgbaColor,
    muted: RgbaColor,
    accent: RgbaColor,
    border_focused: RgbaColor,
    border_unfocused: RgbaColor,
    urgent: RgbaColor,
    privacy: RgbaColor,
}

impl Palette {
    fn from_snapshot(snapshot: &StateSnapshot) -> Self {
        Self {
            bg: color_or(&snapshot.config.theme.background, 0x1c, 0x20, 0x1d),
            fg: color_or(&snapshot.config.theme.foreground, 0xe6, 0xeb, 0xe4),
            muted: color_or(&snapshot.config.theme.muted, 0x8f, 0x9b, 0x8e),
            accent: color_or(&snapshot.config.theme.accent, 0x7e, 0xa8, 0x7b),
            border_focused: color_or(&snapshot.config.theme.border_focused, 0x7e, 0xa8, 0x7b),
            border_unfocused: color_or(&snapshot.config.theme.border_unfocused, 0x36, 0x3d, 0x37),
            urgent: color_or(&snapshot.config.theme.urgent, 0xd9, 0x77, 0x57),
            privacy: color_or(&snapshot.config.theme.privacy_indicator, 0xc4, 0x5c, 0x5c),
        }
    }
}

/// Renders a full desktop scene from `snapshot` (using the focused output's exact geometry,
/// live theme tokens, status bar modules, tiled windows, and Privacy Blackout border).
#[must_use]
pub fn render_desktop_snapshot(snapshot: &StateSnapshot, clock_text: &str) -> Framebuffer {
    let default_out = OutputState {
        geometry: Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        },
        ..OutputState::default()
    };
    let output = snapshot
        .wm
        .focused_output
        .as_deref()
        .and_then(|name| snapshot.wm.outputs.iter().find(|o| o.name == name))
        .or_else(|| snapshot.wm.outputs.first())
        .unwrap_or(&default_out);

    let pal = Palette::from_snapshot(snapshot);
    let mut fb = render_backdrop(output.geometry, &pal);
    render_windows(&mut fb, snapshot, output, &pal);
    if snapshot.config.bar.enabled {
        render_bar(&mut fb, snapshot, output, &pal, clock_text);
    }
    if snapshot.privacy.active {
        fb.stroke_rect(
            Rect {
                x: 0,
                y: 0,
                width: output.geometry.width,
                height: output.geometry.height,
            },
            u32::from(snapshot.config.privacy.indicator_border_px),
            pal.privacy,
        );
    }
    fb
}

fn render_backdrop(geo: Rect, pal: &Palette) -> Framebuffer {
    let wallpaper = RgbaColor {
        r: pal.bg.r.saturating_sub(10),
        g: pal.bg.g.saturating_sub(10),
        b: pal.bg.b.saturating_sub(10),
        a: 255,
    };
    let mut fb = Framebuffer::new(geo.width, geo.height, wallpaper);
    let grid_col = RgbaColor {
        r: pal.bg.r.saturating_add(4),
        g: pal.bg.g.saturating_add(6),
        b: pal.bg.b.saturating_add(4),
        a: 255,
    };
    for gx in (0..geo.width).step_by(48) {
        fb.fill_rect(
            Rect {
                x: i32::try_from(gx).unwrap_or(0),
                y: 0,
                width: 1,
                height: geo.height,
            },
            grid_col,
        );
    }
    for gy in (0..geo.height).step_by(48) {
        fb.fill_rect(
            Rect {
                x: 0,
                y: i32::try_from(gy).unwrap_or(0),
                width: geo.width,
                height: 1,
            },
            grid_col,
        );
    }
    fb
}

fn render_windows(
    fb: &mut Framebuffer,
    snapshot: &StateSnapshot,
    output: &OutputState,
    pal: &Palette,
) {
    let surface_fill = RgbaColor {
        r: pal.bg.r.saturating_add(5),
        g: pal.bg.g.saturating_add(7),
        b: pal.bg.b.saturating_add(6),
        a: 255,
    };
    let header_strip = RgbaColor {
        r: pal.bg.r.saturating_add(14),
        g: pal.bg.g.saturating_add(17),
        b: pal.bg.b.saturating_add(15),
        a: 255,
    };
    let border_px = u32::from(snapshot.config.theme.border_px);

    for win in &snapshot.wm.windows {
        if win.output != output.name || (win.tag_mask & output.selected_tags) == 0 {
            continue;
        }
        let is_focused = snapshot.wm.focused_window_id == Some(win.id);
        let b_color = if win.urgent {
            pal.urgent
        } else if is_focused {
            pal.border_focused
        } else {
            pal.border_unfocused
        };

        fb.fill_rect(win.geometry, surface_fill);
        let content_y = win
            .geometry
            .y
            .saturating_add(i32::try_from(border_px).unwrap_or(2));
        let content_x = win
            .geometry
            .x
            .saturating_add(i32::try_from(border_px).unwrap_or(2));
        let inner_w = win
            .geometry
            .width
            .saturating_sub(border_px.saturating_mul(2));
        fb.fill_rect(
            Rect {
                x: content_x,
                y: content_y,
                width: inner_w,
                height: 26,
            },
            header_strip,
        );
        fb.draw_text(
            content_x.saturating_add(10),
            content_y.saturating_add(7),
            &format!("{}  |  {}", win.app_id, win.title),
            2,
            if is_focused { pal.accent } else { pal.muted },
        );
        render_window_preview_body(
            fb,
            win.geometry,
            &win.app_id,
            pal.accent,
            pal.urgent,
            pal.fg,
            pal.muted,
        );
        fb.stroke_rect(win.geometry, border_px, b_color);
    }
}

fn bar_text_scale_from_pt(font_size_pt: f32) -> u32 {
    if font_size_pt <= 12.0 {
        1
    } else if font_size_pt <= 18.0 {
        2
    } else {
        3
    }
}

fn render_bar_tags(
    fb: &mut Framebuffer,
    output: &OutputState,
    pal: &Palette,
    bar_y: i32,
    bar_h: u32,
    text_y: i32,
    text_scale: u32,
) -> i32 {
    let mut cursor_x = BAR_TAG_START_X;
    let tag_glyph_w = i32::try_from(GLYPH_W.saturating_mul(text_scale)).unwrap_or(5);
    let tag_x_offset = (i32::try_from(BAR_TAG_PILL_WIDTH)
        .unwrap_or(22)
        .saturating_sub(tag_glyph_w)
        / 2)
    .saturating_sub(BAR_TAG_PILL_PAD_X);

    for tag in 1..=9_u8 {
        let bit = 1_u16 << (tag - 1);
        let is_urg = (output.urgent_tags & bit) != 0;
        let is_sel = (output.selected_tags & bit) != 0;
        let is_occ = (output.occupied_tags & bit) != 0;
        if is_urg || is_sel {
            let pill_col = if is_urg { pal.urgent } else { pal.accent };
            fb.fill_rect(
                Rect {
                    x: cursor_x.saturating_sub(BAR_TAG_PILL_PAD_X),
                    y: bar_y + 3,
                    width: BAR_TAG_PILL_WIDTH,
                    height: bar_h.saturating_sub(6),
                },
                pill_col,
            );
            fb.draw_text(
                cursor_x.saturating_add(tag_x_offset),
                text_y,
                &tag.to_string(),
                text_scale,
                pal.bg,
            );
        } else {
            let col = if is_occ { pal.fg } else { pal.muted };
            fb.draw_text(
                cursor_x.saturating_add(tag_x_offset),
                text_y,
                &tag.to_string(),
                text_scale,
                col,
            );
        }
        cursor_x = cursor_x.saturating_add(BAR_TAG_PITCH);
    }
    cursor_x = cursor_x.saturating_add(10);
    let sym = output.layout.symbol();
    fb.draw_text(cursor_x, text_y, sym, text_scale, pal.muted);
    cursor_x.saturating_add(text_pixel_width(sym, text_scale).saturating_add(18))
}

fn render_bar(
    fb: &mut Framebuffer,
    snapshot: &StateSnapshot,
    output: &OutputState,
    pal: &Palette,
    clock_text: &str,
) {
    let bar_h = u32::from(snapshot.config.bar.height_px);
    let text_scale = bar_text_scale_from_pt(snapshot.config.bar.font_size_pt);
    let glyph_h = 7_u32.saturating_mul(text_scale);
    let char_advance = i32::try_from((GLYPH_W + 1).saturating_mul(text_scale)).unwrap_or(6);
    let bar_y = match snapshot.config.bar.edge {
        trellis_proto::config::BarEdge::Top => 0,
        trellis_proto::config::BarEdge::Bottom => {
            i32::try_from(output.geometry.height.saturating_sub(bar_h)).unwrap_or(0)
        }
    };
    fb.fill_rect(
        Rect {
            x: 0,
            y: bar_y,
            width: output.geometry.width,
            height: bar_h,
        },
        pal.bg,
    );
    let text_y =
        bar_y.saturating_add(i32::try_from(bar_h.saturating_sub(glyph_h) / 2).unwrap_or(6));
    let cursor_x = if snapshot.config.bar.has_module(BarModule::Tags) {
        render_bar_tags(fb, output, pal, bar_y, bar_h, text_y, text_scale)
    } else {
        BAR_TAG_START_X
    };

    let mut right_x = i32::try_from(output.geometry.width)
        .unwrap_or(1280)
        .saturating_sub(14);
    if snapshot.config.bar.has_module(BarModule::Clock) {
        let w = text_pixel_width(clock_text, text_scale);
        right_x = right_x.saturating_sub(w);
        fb.draw_text(right_x, text_y, clock_text, text_scale, pal.fg);
        right_x = right_x.saturating_sub(20);
    }

    if snapshot.config.bar.has_module(BarModule::AiStatus) {
        let ai_label = format_bar_ai_label(snapshot);
        let w = text_pixel_width(&ai_label, text_scale);
        right_x = right_x.saturating_sub(w);
        fb.draw_text(
            right_x,
            text_y,
            &ai_label,
            text_scale,
            if snapshot.privacy.active {
                pal.privacy
            } else {
                pal.accent
            },
        );
        right_x = right_x.saturating_sub(18);
    }

    if snapshot.privacy.active {
        let badge = "PRIVACY BLACKOUT";
        let w = text_pixel_width(badge, text_scale);
        right_x = right_x.saturating_sub(w + 14);
        fb.fill_rect(
            Rect {
                x: right_x,
                y: bar_y + 3,
                width: u32::try_from(w + 14).unwrap_or(180),
                height: bar_h.saturating_sub(6),
            },
            pal.privacy,
        );
        fb.draw_text(right_x + 7, text_y, badge, text_scale, pal.bg);
        right_x = right_x.saturating_sub(16);
    }

    if snapshot.config.bar.has_module(BarModule::WindowTitle) {
        let raw_title = output
            .focused_title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or("TRELLIS DESKTOP");
        let avail_px = right_x.saturating_sub(cursor_x).saturating_sub(16).max(0);
        let max_chars = usize::try_from(avail_px / char_advance.max(1)).unwrap_or(0);
        if max_chars > 0 {
            let truncated: String = raw_title.chars().take(max_chars).collect();
            fb.draw_text(cursor_x, text_y, &truncated, text_scale, pal.fg);
        }
    }
}

fn format_bar_ai_label(snapshot: &StateSnapshot) -> String {
    if snapshot.privacy.active {
        return "AI:BLACKOUT".to_owned();
    }
    let mode = match snapshot.ai.provider_mode {
        AiProviderMode::Offline => "OFFLINE",
        AiProviderMode::Local => "LOCAL",
        AiProviderMode::Cloud => "CLOUD",
    };
    let voice = match snapshot.ai.voice_state {
        VoiceState::Off => "",
        VoiceState::WakeWordArmed => " MIC:ARMED",
        VoiceState::WorkshopActive => " WORKSHOP",
        VoiceState::BlackoutSevered => " MIC:CUT",
    };
    snapshot.ai.quota_remaining_pct.map_or_else(
        || format!("AI:{mode}{voice}"),
        |pct| format!("AI:{mode} {pct}%{voice}"),
    )
}

fn render_window_preview_body(
    fb: &mut Framebuffer,
    geo: Rect,
    app_id: &str,
    accent: RgbaColor,
    urgent: RgbaColor,
    fg: RgbaColor,
    muted: RgbaColor,
) {
    let base_x = geo.x.saturating_add(16);
    let base_y = geo.y.saturating_add(44);
    let inner_w = geo.width.saturating_sub(32);
    if inner_w < 80 || geo.height < 120 {
        return;
    }

    if app_id.contains("btop") {
        let bars: [(&str, u32, RgbaColor); 4] = [
            ("CPU 34%", 34, accent),
            ("MEM 48%", 48, accent),
            ("GPU 22%", 22, accent),
            ("TMP 61C", 61, urgent),
        ];
        for (idx, (label, pct, col)) in bars.iter().enumerate() {
            let y = base_y.saturating_add(i32::try_from(idx.saturating_mul(36)).unwrap_or(0));
            fb.draw_text(base_x, y, label, 2, fg);
            let bar_y = y.saturating_add(18);
            let track_w = inner_w.min(460);
            fb.fill_rect(
                Rect {
                    x: base_x,
                    y: bar_y,
                    width: track_w,
                    height: 10,
                },
                muted,
            );
            let fill_w = track_w.saturating_mul(*pct) / 100;
            fb.fill_rect(
                Rect {
                    x: base_x,
                    y: bar_y,
                    width: fill_w,
                    height: 10,
                },
                *col,
            );
        }
    } else if app_id.contains("term") || app_id.contains("foot") {
        let lines = [
            "$ CARGO TEST --WORKSPACE",
            "  TRELLIS-COMP     19 PASSED",
            "  TRELLIS-PROTO    15 PASSED",
            "  TRELLIS-SHELL     5 PASSED",
            "  TRELLIS-SUP       4 PASSED",
            "$ CARGO MUTANTS  49 CAUGHT / 0 MISSED",
            "$ CARGO +NIGHTLY MIRI TEST  34 OK",
        ];
        for (idx, line) in lines.iter().enumerate() {
            let y = base_y.saturating_add(i32::try_from(idx.saturating_mul(24)).unwrap_or(0));
            let col = if line.starts_with('$') { accent } else { fg };
            fb.draw_text(base_x, y, line, 2, col);
        }
    } else {
        let lines = [
            "TRELLIS-COMP  HEADLESS-0  1280X720",
            "LAYOUT: DWL MASTER-STACK  MFACT 0.55",
            "CONFIG: HOT-RELOAD TOML  <10MS",
            "PRIVACY: COMPOSITOR PROTOCOL GATE",
        ];
        for (idx, line) in lines.iter().enumerate() {
            let y = base_y.saturating_add(i32::try_from(idx.saturating_mul(24)).unwrap_or(0));
            fb.draw_text(base_x, y, line, 2, muted);
        }
    }
}

fn color_or(hex: &str, r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor::parse_hex("theme", hex).unwrap_or(RgbaColor { r, g, b, a: 255 })
}

fn text_pixel_width(text: &str, scale: u32) -> i32 {
    let chars = u32::try_from(text.chars().count()).unwrap_or(0);
    i32::try_from(chars.saturating_mul((GLYPH_W + 1).saturating_mul(scale))).unwrap_or(0)
}

#[allow(clippy::too_many_lines)]
const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        ':' => [
            0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000,
        ],
        '.' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        '=' => [
            0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000,
        ],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '<' => [
            0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010,
        ],
        '>' => [
            0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000,
        ],
        '|' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '$' => [
            0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absurd_framebuffer_geometry_is_clamped_not_panicking() {
        // A u32::MAX-wide strip would overflow `width * height * 4`; it must clamp instead.
        // (Only a 1-pixel-high strip, so the test allocates just 64 KiB.)
        let strip = Framebuffer::new(
            u32::MAX,
            1,
            RgbaColor {
                r: 1,
                g: 2,
                b: 3,
                a: 4,
            },
        );
        assert_eq!((strip.width(), strip.height()), (Framebuffer::MAX_SIDE, 1));
        assert_eq!(
            strip.get_pixel(Framebuffer::MAX_SIDE - 1, 0),
            Some(RgbaColor {
                r: 1,
                g: 2,
                b: 3,
                a: 4
            })
        );
    }

    #[test]
    fn headless_renderer_draws_privacy_border_only_when_active() {
        let mut snap = StateSnapshot::default();
        snap.wm.outputs.push(OutputState {
            name: "HEADLESS-0".to_owned(),
            geometry: Rect {
                x: 0,
                y: 0,
                width: 320,
                height: 200,
            },
            ..OutputState::default()
        });
        snap.wm.focused_output = Some("HEADLESS-0".to_owned());

        let normal = render_desktop_snapshot(&snap, "22:00");
        let priv_col = RgbaColor {
            r: 0xc4,
            g: 0x5c,
            b: 0x5c,
            a: 255,
        };
        assert_ne!(normal.get_pixel(0, 0), Some(priv_col));

        snap.privacy.active = true;
        let blackout = render_desktop_snapshot(&snap, "22:00");
        assert_eq!(blackout.get_pixel(0, 0), Some(priv_col));
        assert_eq!(blackout.get_pixel(319, 199), Some(priv_col));
    }

    #[test]
    fn headless_renderer_skips_windows_on_unselected_tags() {
        let mut snap = StateSnapshot::default();
        snap.config.bar.enabled = false;
        snap.wm.outputs.push(OutputState {
            name: "HEADLESS-0".to_owned(),
            geometry: Rect {
                x: 0,
                y: 0,
                width: 200,
                height: 200,
            },
            selected_tags: 0b0000_0001, // Tag 1 only
            ..OutputState::default()
        });
        snap.wm.focused_output = Some("HEADLESS-0".to_owned());
        let baseline = render_desktop_snapshot(&snap, "22:00");

        // Add a window exclusively on Tag 3 (unselected) -> must not alter rendered pixels!
        snap.wm.windows.push(trellis_proto::WindowSummary {
            id: 1,
            app_id: "hidden".to_owned(),
            title: "Hidden".to_owned(),
            output: "HEADLESS-0".to_owned(),
            tag_mask: 0b0000_0100,
            floating: false,
            fullscreen: false,
            urgent: true,
            pid: None,
            geometry: Rect {
                x: 10,
                y: 10,
                width: 100,
                height: 100,
            },
        });
        let with_hidden = render_desktop_snapshot(&snap, "22:00");
        assert_eq!(baseline.as_rgba(), with_hidden.as_rgba());
    }

    #[test]
    fn upscale_integer_doubles_pixels_crisply_for_hidpi() {
        let mut fb = Framebuffer::new(
            2,
            2,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
        );
        let accent = RgbaColor {
            r: 0x6b,
            g: 0xa3,
            b: 0x68,
            a: 255,
        };
        fb.set_pixel(1, 0, accent);

        let up = fb.upscale_integer(2);
        assert_eq!((up.width(), up.height()), (4, 4));
        assert_eq!(up.get_pixel(2, 0), Some(accent));
        assert_eq!(up.get_pixel(3, 0), Some(accent));
        assert_eq!(up.get_pixel(2, 1), Some(accent));
        assert_eq!(up.get_pixel(3, 1), Some(accent));
        assert_ne!(up.get_pixel(0, 0), Some(accent));
    }

    #[test]
    fn blit_rgba_scaled_replicates_legacy_scale1_client_pixels() {
        let mut fb = Framebuffer::new(
            6,
            6,
            RgbaColor {
                r: 10,
                g: 10,
                b: 10,
                a: 255,
            },
        );
        let src = [200_u8, 100, 50, 255, 0, 0, 0, 0];
        fb.blit_rgba_scaled(1, 1, 2, 1, &src, 2);
        let expected = RgbaColor {
            r: 200,
            g: 100,
            b: 50,
            a: 255,
        };
        assert_eq!(fb.get_pixel(1, 1), Some(expected));
        assert_eq!(fb.get_pixel(2, 2), Some(expected));
        // Transparent pixel at src col 1 must not overwrite background.
        assert_eq!(
            fb.get_pixel(3, 1),
            Some(RgbaColor {
                r: 10,
                g: 10,
                b: 10,
                a: 255,
            })
        );
    }

    #[test]
    fn bar_tag_hit_test_matches_rendered_tag_pills() {
        // Tag 1 pill spans x = 9..31, Tag 2 spans x = 35..57, Tag 9 spans x = 217..239.
        assert_eq!(
            hit_test_bar_tag(15.0, 14.0, BarEdge::Top, 28, 1000),
            Some(1)
        );
        assert_eq!(
            hit_test_bar_tag(42.0, 14.0, BarEdge::Top, 28, 1000),
            Some(2)
        );
        assert_eq!(
            hit_test_bar_tag(225.0, 14.0, BarEdge::Top, 28, 1000),
            Some(9)
        );
        // Below bar or in gap between pills must return None.
        assert_eq!(hit_test_bar_tag(15.0, 40.0, BarEdge::Top, 28, 1000), None);
        assert_eq!(hit_test_bar_tag(33.0, 14.0, BarEdge::Top, 28, 1000), None);
        // Bottom bar edge works too.
        assert_eq!(
            hit_test_bar_tag(15.0, 985.0, BarEdge::Bottom, 28, 1000),
            Some(1)
        );
        assert_eq!(
            hit_test_bar_tag(15.0, 14.0, BarEdge::Bottom, 28, 1000),
            None
        );
    }

    #[test]
    fn blit_rgba_scaled_clipped_prevents_csd_shadow_spill_into_neighbor_tile() {
        let neighbor_bg = RgbaColor {
            r: 40,
            g: 180,
            b: 90,
            a: 255,
        };
        let mut fb = Framebuffer::new(10, 4, neighbor_bg);
        // 6x1 premultiplied source with solid red pixels inside tile + faint shadow extending right.
        let src: Vec<u8> = vec![
            200, 10, 10, 255, // x=0
            200, 10, 10, 255, // x=1
            200, 10, 10, 255, // x=2
            200, 10, 10, 255, // x=3
            0, 0, 0, 64, // x=4: CSD shadow spilling past tile clip
            0, 0, 0, 32, // x=5: CSD shadow spilling past tile clip
        ];
        let tile_clip = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        fb.blit_rgba_scaled_clipped(0, 0, 6, 1, &src, 1, tile_clip);
        assert_eq!(
            fb.get_pixel(3, 0),
            Some(RgbaColor {
                r: 200,
                g: 10,
                b: 10,
                a: 255,
            })
        );
        // Neighbor pixels at x=4, x=5 must remain untouched!
        assert_eq!(fb.get_pixel(4, 0), Some(neighbor_bg));
        assert_eq!(fb.get_pixel(5, 0), Some(neighbor_bg));
    }
}
