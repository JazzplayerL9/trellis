//! Bounds-checked drawing primitives for the shell's `wl_shm` `Argb8888` canvases.
//!
//! Every software-rendered shell surface (the layer-shell bar, the `Super+N` note popup, the
//! lock screen) draws into a plain byte slice in Wayland's `Argb8888` layout, which is
//! `[B, G, R, A]` per pixel in memory on little-endian machines, with **premultiplied** alpha
//! (the `wl_shm` convention). [`Canvas`] wraps such a slice with its dimensions and offers:
//!
//! - [`Canvas::fill_rect`]: an opaque copy (no blending), matching what the older free
//!   functions did so exact-colour pixel tests keep working;
//! - [`Canvas::fill_rounded_rect`]: a rectangle with anti-aliased round corners, used for the
//!   bar's pills;
//! - [`Canvas::blend`]: one pixel composited with a coverage value, which is what
//!   the text renderer uses for anti-aliased glyphs.
//!
//! Nothing here can panic or write out of bounds: every write goes through `get_mut`, and a
//! slice shorter than `width * height * 4` simply drops the writes that do not fit.
//!
//! Colours are [`ecolor::Color32`], which already stores premultiplied RGBA, so blending is the
//! standard premultiplied "source over" operator done in 8-bit sRGB space, the same space
//! `pixman`/`cairo` (and therefore waybar, fuzzel and hyprlock) composite glyph masks in.

use ecolor::Color32;

/// A mutable view of an `Argb8888` (`[B, G, R, A]`, premultiplied) pixel buffer.
pub struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: u32,
    height: u32,
    clip: Clip,
}

/// The part of a canvas that is drawn on: columns `x0..x1` of the rows `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clip {
    /// First column.
    pub x0: u32,
    /// First row.
    pub y0: u32,
    /// Past the last column.
    pub x1: u32,
    /// Past the last row.
    pub y1: u32,
}

impl Clip {
    /// Whether nothing at all is in it.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

impl<'a> Canvas<'a> {
    /// Wraps `pixels` as a `width × height` canvas.
    ///
    /// The slice is not required to be exactly `width * height * 4` bytes: writes past its end
    /// are ignored, so a short or empty slice is safe (it just draws nothing).
    #[must_use]
    pub const fn new(pixels: &'a mut [u8], width: u32, height: u32) -> Self {
        Self {
            pixels,
            width,
            height,
            clip: Clip {
                x0: 0,
                y0: 0,
                x1: width,
                y1: height,
            },
        }
    }

    /// The same canvas, drawn on only inside `(x, y, w, h)` and inside what it was limited to
    /// already. Its size and all positions stay as they are.
    #[must_use]
    pub fn clipped(&mut self, x: u32, y: u32, w: u32, h: u32) -> Canvas<'_> {
        Canvas {
            pixels: &mut *self.pixels,
            width: self.width,
            height: self.height,
            clip: Clip {
                x0: self.clip.x0.max(x),
                y0: self.clip.y0.max(y),
                x1: self.clip.x1.min(x.saturating_add(w)),
                y1: self.clip.y1.min(y.saturating_add(h)),
            },
        }
    }

    /// The part that is drawn on.
    #[must_use]
    pub const fn clip(&self) -> Clip {
        self.clip
    }

    /// Canvas width in buffer pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Canvas height in buffer pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Byte offset of pixel `(x, y)`, or `None` if it lies outside the canvas.
    fn offset(&self, x: i64, y: i64) -> Option<usize> {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return None;
        }
        let idx = y
            .checked_mul(i64::from(self.width))?
            .checked_add(x)?
            .checked_mul(4)?;
        usize::try_from(idx).ok()
    }

    /// Returns the `[B, G, R, A]` bytes at `(x, y)`, or `None` outside the canvas.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let idx = self.offset(i64::from(x), i64::from(y))?;
        let px = self.pixels.get(idx..idx.checked_add(4)?)?;
        let mut out = [0_u8; 4];
        out.copy_from_slice(px);
        Some(out)
    }

    /// Overwrites the rectangle `(x, y, w, h)` with `color` (no blending), clipped to the
    /// canvas.
    pub fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: Color32) {
        let x_end = x.saturating_add(w).min(self.clip.x1);
        let y_end = y.saturating_add(h).min(self.clip.y1);
        let (x, y) = (x.max(self.clip.x0), y.max(self.clip.y0));
        let bgra = [color.b(), color.g(), color.r(), color.a()];
        for py in y..y_end {
            self.copy_span(x, x_end, py, bgra);
        }
    }

    /// Overwrites the pixels `x..x_end` of row `y`, which is a memory fill and so far cheaper
    /// than going pixel by pixel. Both must be inside the clip.
    fn copy_span(&mut self, x: u32, x_end: u32, y: u32, bgra: [u8; 4]) {
        let len = usize::try_from(x_end.saturating_sub(x)).unwrap_or(0);
        let Some(start) = self.offset(i64::from(x), i64::from(y)) else {
            return;
        };
        let end = start
            .saturating_add(len.saturating_mul(4))
            .min(self.pixels.len());
        if let Some(row) = self.pixels.get_mut(start..end) {
            row.as_chunks_mut::<4>().0.fill(bgra);
        }
    }

    /// [`Self::blend`] at full coverage for the pixels `x..x_end` of row `y`.
    fn blend_span(&mut self, x: u32, x_end: u32, y: u32, color: Color32) {
        if color.a() == u8::MAX {
            self.copy_span(x, x_end, y, [color.b(), color.g(), color.r(), color.a()]);
            return;
        }
        for px in x..x_end {
            self.blend(i64::from(px), i64::from(y), color, u8::MAX);
        }
    }

    /// Composites `color` over pixel `(x, y)` with `coverage` (`0` = untouched, `255` = the
    /// full colour). Coordinates outside the clip are ignored.
    ///
    /// Uses premultiplied source-over: `dst = src·c + dst·(1 − αsrc·c)`, rounding to nearest.
    pub fn blend(&mut self, x: i64, y: i64, color: Color32, coverage: u8) {
        if coverage == 0 {
            return;
        }
        let (columns, rows) = (self.clip.x0..self.clip.x1, self.clip.y0..self.clip.y1);
        if !columns.contains(&u32::try_from(x).unwrap_or(u32::MAX))
            || !rows.contains(&u32::try_from(y).unwrap_or(u32::MAX))
        {
            return;
        }
        let Some(idx) = self.offset(x, y) else {
            return;
        };
        let Some(dst) = self.pixels.get_mut(idx..idx.saturating_add(4)) else {
            return;
        };
        let cov = u32::from(coverage);
        let src_a = mul_div255(u32::from(color.a()), cov);
        let keep = 255_u32.saturating_sub(src_a);
        let src = [color.b(), color.g(), color.r(), color.a()];
        for (d, s) in dst.iter_mut().zip(src) {
            let value =
                mul_div255(u32::from(s), cov).saturating_add(mul_div255(u32::from(*d), keep));
            *d = u8::try_from(value.min(255)).unwrap_or(u8::MAX);
        }
    }

    /// Fills `(x, y, w, h)` with `color`, rounding each corner with `radius` pixels and
    /// anti-aliasing the curved edges. The radius is clamped to half the shorter side, so a
    /// large radius gives a stadium-shaped pill; `radius <= 0` is a plain blended rectangle.
    pub fn fill_rounded_rect(
        &mut self,
        left: u32,
        top: u32,
        rect_w: u32,
        rect_h: u32,
        radius: f32,
        color: Color32,
    ) {
        if rect_w == 0 || rect_h == 0 {
            return;
        }
        let (fw, fh) = (f64::from(rect_w), f64::from(rect_h));
        let corner = if radius.is_finite() {
            f64::from(radius).clamp(0.0, fw.min(fh) / 2.0)
        } else {
            0.0
        };
        let x_end = left.saturating_add(rect_w).min(self.clip.x1);
        let y_end = top.saturating_add(rect_h).min(self.clip.y1);
        let x_start = left.max(self.clip.x0).min(x_end);
        // Only the columns and rows of the corners need the distance below.
        // At most half of a `u32` by the clamp above.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bend = corner.ceil() as u32;
        let straight = |at: u32, from: u32, size: u32| {
            at >= from.saturating_add(bend) && at < from.saturating_add(size.saturating_sub(bend))
        };
        let inner = left.saturating_add(bend).clamp(x_start, x_end);
        let inner_end = left
            .saturating_add(rect_w.saturating_sub(bend))
            .clamp(inner, x_end);
        for py in top.max(self.clip.y0)..y_end {
            if straight(py, top, rect_h) {
                self.blend_span(x_start, x_end, py, color);
                continue;
            }
            self.blend_span(inner, inner_end, py, color);
            for px in (x_start..inner).chain(inner_end..x_end) {
                // Distance from the pixel centre to the nearest point of the inner (unrounded)
                // rectangle; inside a corner region this is the distance to the corner centre.
                let cx = f64::from(px) + 0.5 - f64::from(left);
                let cy = f64::from(py) + 0.5 - f64::from(top);
                let dx = (corner - cx).max(cx - (fw - corner)).max(0.0);
                let dy = (corner - cy).max(cy - (fh - corner)).max(0.0);
                let coverage = if dx > 0.0 && dy > 0.0 {
                    (corner - dx.hypot(dy) + 0.5).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                self.blend(i64::from(px), i64::from(py), color, unit_to_u8(coverage));
            }
        }
    }
}

impl Canvas<'_> {
    /// Composites a premultiplied `[B, G, R, A]` image of `img_w × img_h` pixels with its
    /// top-left corner at `(left, top)` (source over, clipped to the canvas). Used for tray
    /// icons. A `bgra` slice shorter than `img_w * img_h * 4` draws only the pixels it holds.
    pub fn blit_premultiplied(&mut self, left: u32, top: u32, img_w: u32, img_h: u32, bgra: &[u8]) {
        let row_len = usize::try_from(img_w).unwrap_or(0).saturating_mul(4);
        if row_len == 0 {
            return;
        }
        for (row, line) in bgra
            .chunks(row_len)
            .take(usize::try_from(img_h).unwrap_or(0))
            .enumerate()
        {
            let y = i64::from(top).saturating_add(i64::try_from(row).unwrap_or(i64::MAX));
            for (col, px) in line.as_chunks::<4>().0.iter().enumerate() {
                let [blue, green, red, alpha] = *px;
                let x = i64::from(left).saturating_add(i64::try_from(col).unwrap_or(i64::MAX));
                let color = Color32::from_rgba_premultiplied(red, green, blue, alpha);
                self.blend(x, y, color, 255);
            }
        }
    }
}

/// `a * b / 255`, rounded to nearest, for `a, b <= 255`.
const fn mul_div255(a: u32, b: u32) -> u32 {
    let t = a.saturating_mul(b).saturating_add(128);
    (t.saturating_add(t >> 8)) >> 8
}

/// Maps `0.0..=1.0` to `0..=255`, rounding; out-of-range or NaN input clamps.
fn unit_to_u8(v: f64) -> u8 {
    if v.is_nan() {
        return 0;
    }
    let scaled = (v.clamp(0.0, 1.0) * 255.0).round();
    // In range by the clamp above.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = scaled as u8;
    byte
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color32 = Color32::from_rgb(200, 10, 20);
    const BG: Color32 = Color32::from_rgb(10, 20, 30);

    fn bgra(c: Color32) -> [u8; 4] {
        [c.b(), c.g(), c.r(), c.a()]
    }

    /// The rounded rectangle as first written: every pixel measures its distance. Slow, and
    /// what the faster one must look like.
    fn plainly(canvas: &mut Canvas<'_>, at: [u32; 4], radius: f64, color: Color32) {
        let [left, top, w, h] = at;
        let (fw, fh) = (f64::from(w), f64::from(h));
        let corner = radius.clamp(0.0, fw.min(fh) / 2.0);
        for y in top..(top + h).min(canvas.height()) {
            for x in left..(left + w).min(canvas.width()) {
                let cx = f64::from(x) + 0.5 - f64::from(left);
                let cy = f64::from(y) + 0.5 - f64::from(top);
                let dx = (corner - cx).max(cx - (fw - corner)).max(0.0);
                let dy = (corner - cy).max(cy - (fh - corner)).max(0.0);
                let coverage = if dx > 0.0 && dy > 0.0 {
                    (corner - dx.hypot(dy) + 0.5).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                canvas.blend(i64::from(x), i64::from(y), color, unit_to_u8(coverage));
            }
        }
    }

    #[test]
    fn a_rounded_rectangle_looks_as_if_every_pixel_measured_its_distance() {
        let glass = RED.gamma_multiply(0.4);
        for size in [[0, 0], [1, 1], [2, 9], [7, 7], [12, 5], [33, 20], [60, 60]] {
            for corner in [[0, 0], [3, 5], [30, 25]] {
                for radius in [0.0_f32, 0.4, 1.0, 3.5, 6.0, 9.7, 400.0] {
                    for color in [RED, glass] {
                        let at = [corner[0], corner[1], size[0], size[1]];
                        let (mut fast, mut plain) =
                            (vec![70_u8; 40 * 32 * 4], vec![70; 40 * 32 * 4]);
                        let mut canvas = Canvas::new(&mut fast, 40, 32);
                        canvas.fill_rounded_rect(at[0], at[1], at[2], at[3], radius, color);
                        plainly(
                            &mut Canvas::new(&mut plain, 40, 32),
                            at,
                            f64::from(radius),
                            color,
                        );
                        assert_eq!(fast, plain, "{at:?} radius {radius} {color:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_clipped_canvas_draws_the_same_and_only_inside() {
        let draw = |canvas: &mut Canvas<'_>| {
            canvas.fill_rect(2, 1, 30, 9, BG);
            canvas.fill_rounded_rect(1, 3, 36, 26, 9.5, RED.gamma_multiply(0.6));
            canvas.fill_rounded_rect(10, 8, 12, 12, 4.0, BG);
            canvas.blit_premultiplied(20, 20, 3, 3, &[200; 36]);
            canvas.blend(0, 0, RED, 99);
        };
        let blank = vec![70_u8; 40 * 32 * 4];
        let mut whole = blank.clone();
        draw(&mut Canvas::new(&mut whole, 40, 32));
        for [x, y, w, h] in [
            [0, 0, 40, 32],
            [0, 0, 1, 1],
            [3, 4, 9, 11],
            [20, 0, 3, 32],
            [30, 20, 99, u32::MAX],
            [12, 12, 0, 5],
            [50, 50, 4, 4],
        ] {
            let mut part = blank.clone();
            let mut canvas = Canvas::new(&mut part, 40, 32);
            let mut clipped = canvas.clipped(x, y, w, h);
            draw(&mut clipped);
            let empty = w == 0 || x >= 40;
            assert_eq!(clipped.clip().is_empty(), empty);
            for (i, px) in part.as_chunks::<4>().0.iter().enumerate() {
                let i = u32::try_from(i).unwrap_or(0);
                let (px_x, px_y) = (i % 40, i / 40);
                let inside = (x..x.saturating_add(w)).contains(&px_x)
                    && (y..y.saturating_add(h)).contains(&px_y);
                let like = if inside {
                    &mut whole
                } else {
                    &mut blank.clone()
                };
                let want = Canvas::new(like, 40, 32).pixel(px_x, px_y);
                assert_eq!(Some(*px), want, "({px_x}, {px_y}) in {x} {y} {w} {h}");
            }
        }
    }

    #[test]
    fn blit_composites_premultiplied_pixels_and_clips() {
        let mut buf = vec![0_u8; 3 * 2 * 4];
        let mut c = Canvas::new(&mut buf, 3, 2);
        c.fill_rect(0, 0, 3, 2, BG);
        // Opaque red, then half-transparent white (premultiplied 128s), then transparent.
        let img = [0, 0, 255, 255, 128, 128, 128, 128, 0, 0, 0, 0];
        c.blit_premultiplied(1, 1, 3, 1, &img);
        assert_eq!(c.pixel(0, 1), Some(bgra(BG)), "left of the image untouched");
        assert_eq!(c.pixel(1, 1), Some([0, 0, 255, 255]));
        // 128 + BG·(127/255): B 30→143, G 20→138, R 10→133.
        assert_eq!(c.pixel(2, 1), Some([143, 138, 133, 255]));
        assert_eq!(c.pixel(1, 0), Some(bgra(BG)), "rows above untouched");
        // Off-canvas, short and empty images never panic.
        c.blit_premultiplied(5, 5, 3, 1, &img);
        c.blit_premultiplied(0, 0, 4, 4, img.get(..4).unwrap_or(&[]));
        c.blit_premultiplied(0, 0, 0, 0, &[]);
        assert_eq!(c.pixel(0, 0), Some([0, 0, 255, 255]));
    }

    #[test]
    fn fill_rect_clips_and_ignores_short_buffers() {
        let mut buf = vec![0_u8; 4 * 4 * 4];
        let mut c = Canvas::new(&mut buf, 4, 4);
        c.fill_rect(2, 2, 10, 10, RED);
        assert_eq!(c.pixel(3, 3), Some(bgra(RED)));
        assert_eq!(c.pixel(1, 1), Some([0; 4]));
        assert_eq!(c.pixel(4, 0), None, "outside the canvas");

        let mut short = [0_u8; 5];
        let mut c = Canvas::new(&mut short, 64, 64);
        c.fill_rect(0, 0, 64, 64, RED);
        c.blend(-1, 0, RED, 255);
        c.fill_rounded_rect(0, 0, 64, 64, 8.0, RED);
        assert_eq!(c.pixel(0, 0), Some(bgra(RED)));
        assert_eq!(c.pixel(1, 0), None, "second pixel does not fit in 5 bytes");
    }

    #[test]
    fn blend_mixes_by_coverage_and_respects_extremes() {
        let mut buf = vec![0_u8; 3 * 4];
        let mut c = Canvas::new(&mut buf, 3, 1);
        c.fill_rect(0, 0, 3, 1, BG);
        c.blend(0, 0, RED, 255);
        c.blend(1, 0, RED, 128);
        c.blend(2, 0, RED, 0);
        assert_eq!(
            c.pixel(0, 0),
            Some(bgra(RED)),
            "full coverage is the colour"
        );
        assert_eq!(
            c.pixel(2, 0),
            Some(bgra(BG)),
            "zero coverage leaves the pixel"
        );
        let mid = c.pixel(1, 0).unwrap_or_default();
        // Halfway between BG and RED on every channel (±1 for rounding).
        assert!(mid[2].abs_diff(105) <= 1, "red channel {mid:?}");
        assert!(mid[1].abs_diff(15) <= 1, "green channel {mid:?}");
        assert!(mid[0].abs_diff(25) <= 1, "blue channel {mid:?}");
        assert_eq!(mid[3], 255, "opaque stays opaque");
    }

    #[test]
    fn rounded_rect_has_soft_corners_and_a_solid_middle() {
        let (w, h) = (40_u32, 20_u32);
        let mut buf = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
        let mut c = Canvas::new(&mut buf, w, h);
        c.fill_rect(0, 0, w, h, BG);
        c.fill_rounded_rect(0, 0, w, h, 8.0, RED);
        assert_eq!(
            c.pixel(0, 0),
            Some(bgra(BG)),
            "the very corner stays background"
        );
        assert_eq!(c.pixel(20, 10), Some(bgra(RED)), "middle is solid");
        assert_eq!(
            c.pixel(20, 0),
            Some(bgra(RED)),
            "straight top edge is solid"
        );
        let soft = (0..8).any(|i| {
            c.pixel(i, 2)
                .is_some_and(|p| p != bgra(BG) && p != bgra(RED))
        });
        assert!(soft, "the curve has anti-aliased in-between pixels");

        // A zero radius is a plain rectangle; NaN radius is treated as zero.
        c.fill_rect(0, 0, w, h, BG);
        c.fill_rounded_rect(0, 0, w, h, f32::NAN, RED);
        assert_eq!(c.pixel(0, 0), Some(bgra(RED)));
    }

    #[test]
    fn mul_div255_is_exact_at_the_ends() {
        assert_eq!(mul_div255(255, 255), 255);
        assert_eq!(mul_div255(0, 255), 0);
        assert_eq!(mul_div255(255, 0), 0);
        assert_eq!(mul_div255(128, 255), 128);
        assert_eq!(unit_to_u8(f64::NAN), 0);
        assert_eq!(unit_to_u8(2.0), 255);
        assert_eq!(unit_to_u8(0.5), 128);
    }
}
