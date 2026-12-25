//! CPU drawing of borders, shadows and transformed surfaces onto a [`Framebuffer`].
//!
//! The GPU does the same in `shaders`; both use the formulas in [`super::shape`]. Colors here
//! are blended in premultiplied sRGB, like the GLES path.

// See `shape`: per-pixel code mirrors the shaders and must not call libm for `mul_add`.
#![allow(clippy::suboptimal_flops)]

use trellis_proto::Rect;
use trellis_proto::config::RgbaColor;

use super::shape::{
    RoundedRect, clip_bounds, corner_split, diagonal, frame_regions, grow, intersect, pos, px,
    ring_hole, shadow_falloff,
};
use crate::headless_render::Framebuffer;

/// A window border: a ring along the inside edge of `rect`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderPaint {
    /// Window rectangle, physical pixels.
    pub rect: Rect,
    /// Outer corner radius.
    pub radius: u32,
    /// Ring thickness.
    pub thickness: u32,
    /// Color at the top-left corner.
    pub start: RgbaColor,
    /// Color at the bottom-right corner.
    pub end: RgbaColor,
    /// Opacity (`0..=1`).
    pub alpha: f32,
}

impl BorderPaint {
    /// Rectangles that contain every pixel of the ring.
    #[must_use]
    pub fn regions(&self) -> Vec<Rect> {
        frame_regions(self.rect, ring_hole(self.rect, self.radius, self.thickness))
    }
}

/// A soft shadow around `rect`, cut out where the shape itself is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowPaint {
    /// Rectangle of the shape that casts the shadow, physical pixels.
    pub rect: Rect,
    /// Corner radius of that shape.
    pub radius: u32,
    /// Reach of the shadow.
    pub size: u32,
    /// How far down it falls.
    pub offset_y: u32,
    /// Color; its alpha is the strength at the edge.
    pub color: RgbaColor,
    /// Opacity (`0..=1`).
    pub alpha: f32,
}

impl ShadowPaint {
    /// The shape's rectangle moved down by the offset.
    #[must_use]
    pub fn cast(&self) -> Rect {
        Rect {
            y: self
                .rect
                .y
                .saturating_add(i32::try_from(self.offset_y).unwrap_or(0)),
            ..self.rect
        }
    }

    /// Everything the shadow can reach.
    #[must_use]
    pub fn bounds(&self) -> Rect {
        grow(self.cast(), self.size)
    }

    /// Rectangles that contain every visible pixel of the shadow.
    #[must_use]
    pub fn regions(&self) -> Vec<Rect> {
        frame_regions(self.bounds(), ring_hole(self.rect, self.radius, 0))
    }
}

/// RGBA8 pixels (premultiplied) to draw, stretched to `dst`.
#[derive(Debug, Clone, Copy)]
pub struct SurfacePaint<'a> {
    /// Source width in pixels.
    pub width: u32,
    /// Source height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: &'a [u8],
    /// Where the whole source goes, physical pixels.
    pub dst: Rect,
    /// Shape it is clipped to.
    pub clip: RoundedRect,
    /// Opacity (`0..=1`).
    pub alpha: f32,
}

/// A straight-alpha color as premultiplied `0..=255` floats, `coverage` applied.
fn premultiplied(c: [f32; 4], coverage: f32) -> [f32; 4] {
    let a = c[3] / 255.0 * coverage;
    [c[0] * a, c[1] * a, c[2] * a, 255.0 * a]
}

fn channels(c: RgbaColor) -> [f32; 4] {
    [c.r, c.g, c.b, c.a].map(f32::from)
}

/// `v` as the nearest byte.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn byte(v: f32) -> u8 {
    (v + 0.5) as u8
}

/// Blends a premultiplied `0..=255` color over `dst`, which stays opaque if it was.
fn blend(dst: &mut [u8; 4], src: [f32; 4]) {
    let keep = 1.0 - src[3] / 255.0;
    for (d, s) in dst.iter_mut().zip(src) {
        *d = byte(f32::from(*d) * keep + s);
    }
}

/// Runs `f(pixel, centre x, centre y)` for every pixel of `area` inside the framebuffer.
fn for_each_pixel(fb: &mut Framebuffer, area: Rect, mut f: impl FnMut(&mut [u8; 4], f32, f32)) {
    let screen = Rect {
        x: 0,
        y: 0,
        width: fb.width(),
        height: fb.height(),
    };
    let Some(area) = intersect(area, screen) else {
        return;
    };
    for row in 0..area.height {
        let y = area.y.unsigned_abs().saturating_add(row);
        let x = area.x.unsigned_abs();
        for (pixel, col) in fb.row_mut(x, y, area.width).iter_mut().zip(0..) {
            f(pixel, px(x + col) + 0.5, px(y) + 0.5);
        }
    }
}

impl Framebuffer {
    /// Fills `rect` with black at opacity `alpha`: what a fullscreen window lies on.
    pub fn draw_backing(&mut self, rect: Rect, alpha: f32) {
        for_each_pixel(self, rect, |pixel, _, _| {
            blend(pixel, [0.0, 0.0, 0.0, 255.0 * alpha]);
        });
    }

    /// Draws a window border.
    pub fn draw_border(&mut self, b: &BorderPaint) {
        let outer = RoundedRect::new(b.rect, b.radius);
        let inner = outer.inset(px(b.thickness));
        let (start, end) = (channels(b.start), channels(b.end));
        for part in b.regions() {
            for_each_pixel(self, part, |pixel, x, y| {
                let ring = outer.coverage(x, y) * (1.0 - inner.coverage(x, y));
                if ring > 0.0 {
                    let k = diagonal(b.rect, x, y);
                    let mut color = start;
                    for (c, e) in color.iter_mut().zip(end) {
                        *c += (e - *c) * k;
                    }
                    blend(pixel, premultiplied(color, ring * b.alpha));
                }
            });
        }
    }

    /// Draws a shadow.
    pub fn draw_shadow(&mut self, s: &ShadowPaint) {
        let shape = RoundedRect::new(s.rect, s.radius);
        let cast = RoundedRect::new(s.cast(), s.radius);
        let color = channels(s.color);
        for part in s.regions() {
            for_each_pixel(self, part, |pixel, x, y| {
                let strength =
                    shadow_falloff(cast.distance(x, y), px(s.size)) * (1.0 - shape.coverage(x, y));
                if strength > 0.0 {
                    blend(pixel, premultiplied(color, strength * s.alpha));
                }
            });
        }
    }

    /// Draws a client surface: whole-number scaling is pixel-exact (nearest), anything else
    /// (a window in motion, a `wp_viewport`) is bilinear like the GPU's sampler.
    pub fn draw_surface(&mut self, s: &SurfacePaint<'_>) {
        let Some(visible) = intersect(s.dst, clip_bounds(s.clip)) else {
            return;
        };
        let factor = whole_scale(s);
        let (plain, corners) = corner_split(s.clip, visible);
        for part in plain {
            match factor {
                Some(f) if s.alpha >= 1.0 => self
                    .blit_rgba_scaled_clipped(s.dst.x, s.dst.y, s.width, s.height, s.rgba, f, part),
                _ => self.draw_sampled(s, factor, part, false),
            }
        }
        for part in corners {
            self.draw_sampled(s, factor, part, true);
        }
    }

    fn draw_sampled(&mut self, s: &SurfacePaint<'_>, factor: Option<u32>, part: Rect, cut: bool) {
        for_each_pixel(self, part, |pixel, x, y| {
            let coverage = if cut { s.clip.coverage(x, y) } else { 1.0 } * s.alpha;
            if coverage > 0.0 {
                let color = sample(s, factor, x - pos(s.dst.x), y - pos(s.dst.y));
                blend(pixel, color.map(|c| c * coverage));
            }
        });
    }
}

/// The whole number `dst` is larger than the source by, if it is the same in both directions.
fn whole_scale(s: &SurfacePaint<'_>) -> Option<u32> {
    let f = s.dst.width.checked_div(s.width)?;
    (f > 0
        && s.width.checked_mul(f) == Some(s.dst.width)
        && s.height.checked_mul(f) == Some(s.dst.height))
    .then_some(f)
}

/// Source color for the point `(x, y)` relative to the destination's corner.
fn sample(s: &SurfacePaint<'_>, factor: Option<u32>, x: f32, y: f32) -> [f32; 4] {
    if let Some(f) = factor {
        return texel(s, (x / px(f)).floor(), (y / px(f)).floor());
    }
    let across = x / px(s.dst.width.max(1)) * px(s.width) - 0.5;
    let down = y / px(s.dst.height.max(1)) * px(s.height) - 0.5;
    let (u0, v0) = (across.floor(), down.floor());
    let (fu, fv) = (across - u0, down - v0);
    let lerp = |a: [f32; 4], b: [f32; 4], k: f32| {
        let mut out = a;
        for (o, b) in out.iter_mut().zip(b) {
            *o += (b - *o) * k;
        }
        out
    };
    let top = lerp(texel(s, u0, v0), texel(s, u0 + 1.0, v0), fu);
    let bottom = lerp(texel(s, u0, v0 + 1.0), texel(s, u0 + 1.0, v0 + 1.0), fu);
    lerp(top, bottom, fv)
}

/// The source pixel at whole coordinates, clamped to the edge.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn texel(s: &SurfacePaint<'_>, x: f32, y: f32) -> [f32; 4] {
    // Negative floats saturate to 0 in the cast, which is the clamp wanted here.
    let at = |v: f32, len: u32| (v as usize).min(len.saturating_sub(1) as usize);
    let idx = (at(y, s.height) * s.width as usize + at(x, s.width)) * 4;
    s.rgba
        .get(idx..)
        .and_then(<[u8]>::first_chunk::<4>)
        .map_or([0.0; 4], |p| p.map(f32::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
        RgbaColor { r, g, b, a: 255 }
    }
    const BLACK: RgbaColor = rgb(0, 0, 0);
    const WHITE: RgbaColor = rgb(255, 255, 255);
    const RECT: Rect = Rect {
        x: 10,
        y: 10,
        width: 60,
        height: 40,
    };

    fn canvas() -> Framebuffer {
        Framebuffer::new(80, 60, BLACK)
    }

    fn border(radius: u32, end: RgbaColor) -> BorderPaint {
        BorderPaint {
            rect: RECT,
            radius,
            thickness: 3,
            start: WHITE,
            end,
            alpha: 1.0,
        }
    }

    #[test]
    fn square_solid_border_equals_the_plain_stroke() {
        let mut ours = canvas();
        ours.draw_border(&border(0, WHITE));
        let mut plain = canvas();
        plain.stroke_rect(RECT, 3, WHITE);
        assert_eq!(ours.as_rgba(), plain.as_rgba());
    }

    #[test]
    fn rounded_border_skips_the_corner_and_is_antialiased() {
        let mut fb = canvas();
        fb.draw_border(&border(12, WHITE));
        assert_eq!(fb.get_pixel(10, 10), Some(BLACK));
        assert_eq!(fb.get_pixel(40, 10), Some(WHITE));
        assert_eq!(fb.get_pixel(40, 13), Some(BLACK));
        let soft = (10..22).any(|x| fb.get_pixel(x, 12).is_some_and(|p| p.r > 20 && p.r < 235));
        assert!(soft, "no antialiased pixel in the corner");
    }

    #[test]
    fn gradient_runs_from_start_to_end() -> Result<(), &'static str> {
        let mut fb = canvas();
        fb.draw_border(&border(0, rgb(255, 0, 0)));
        let first = fb.get_pixel(10, 10).ok_or("first")?;
        let last = fb.get_pixel(69, 49).ok_or("last")?;
        assert!(first.g > 250 && last.g < 5 && last.r == 255);
        Ok(())
    }

    #[test]
    fn shadow_is_outside_only_darkest_at_the_edge_and_falls_down() -> Result<(), &'static str> {
        let mut fb = Framebuffer::new(80, 60, WHITE);
        fb.draw_shadow(&ShadowPaint {
            rect: RECT,
            radius: 4,
            size: 8,
            offset_y: 2,
            color: RgbaColor { a: 128, ..BLACK },
            alpha: 1.0,
        });
        let at = |x, y| fb.get_pixel(x, y).map(|p| p.r).ok_or("pixel");
        assert_eq!(at(40, 30)?, 255, "inside the window");
        assert_eq!(at(40, 10)?, 255, "the window's own first row");
        assert_eq!(at(69, 30)?, 255, "the window's own last column");
        let (near, far) = (at(40, 50)?, at(40, 56)?);
        assert!(near < far && far < 255, "{near} {far}");
        assert!(at(40, 50)? < at(40, 9)?, "must fall downwards");
        assert_eq!(at(40, 0)?, 255, "beyond its reach");
        Ok(())
    }

    fn surface(clip: RoundedRect, dst: Rect, rgba: &[u8], side: u32) -> SurfacePaint<'_> {
        SurfacePaint {
            width: side,
            height: side,
            rgba,
            dst,
            clip,
            alpha: 1.0,
        }
    }

    #[test]
    fn unrounded_surface_equals_the_plain_blit() {
        let src: Vec<u8> = (0..400_u32)
            .flat_map(|i| [u8::try_from(i % 200).unwrap_or(0), 7, 9, 255])
            .collect();
        let dst = Rect {
            x: 5,
            y: 5,
            width: 40,
            height: 40,
        };
        let mut ours = canvas();
        ours.draw_surface(&surface(RoundedRect::new(RECT, 0), dst, &src, 20));
        let mut plain = canvas();
        plain.blit_rgba_scaled_clipped(5, 5, 20, 20, &src, 2, RECT);
        assert_eq!(ours.as_rgba(), plain.as_rgba());
    }

    #[test]
    fn rounded_surface_is_cut_only_in_its_corners() {
        let src = [255_u8; 60 * 60 * 4];
        let dst = Rect { height: 60, ..RECT };
        let mut fb = canvas();
        fb.draw_surface(&surface(RoundedRect::new(RECT, 10), dst, &src, 60));
        assert_eq!(fb.get_pixel(10, 10), Some(BLACK));
        assert_eq!(fb.get_pixel(69, 49), Some(BLACK));
        assert_eq!(fb.get_pixel(10, 30), Some(WHITE));
        assert_eq!(fb.get_pixel(40, 10), Some(WHITE));
        assert_eq!(fb.get_pixel(40, 50), Some(BLACK));
    }

    #[test]
    fn stretched_surface_interpolates_and_fades() -> Result<(), &'static str> {
        // Left half black, right half white, 2x2, stretched to 60x40.
        let src = [
            0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
        ];
        let mut fb = canvas();
        let mut s = surface(RoundedRect::new(RECT, 0), RECT, &src, 2);
        fb.draw_surface(&s);
        let mid = fb.get_pixel(40, 30).ok_or("mid")?;
        assert!((120..140).contains(&mid.r), "{mid:?}");
        assert_eq!(fb.get_pixel(69, 30), Some(WHITE));

        let mut faded = canvas();
        s.alpha = 0.5;
        faded.draw_surface(&s);
        assert_eq!(faded.get_pixel(69, 30), Some(rgb(128, 128, 128)));
        Ok(())
    }

    #[test]
    fn malformed_surfaces_and_off_screen_shapes_do_nothing() {
        let far = Rect {
            x: i32::MAX - 5,
            y: i32::MIN,
            width: u32::MAX,
            height: 10,
        };
        let mut fb = canvas();
        fb.draw_surface(&surface(RoundedRect::new(RECT, 9), far, &[1, 2], 0));
        fb.draw_border(&BorderPaint {
            rect: far,
            ..border(9, WHITE)
        });
        assert_eq!(fb.as_rgba(), canvas().as_rgba());
        // Too few bytes reads as transparent.
        fb.draw_surface(&surface(RoundedRect::new(RECT, 9), RECT, &[1, 2], 7));
        assert_eq!(fb.as_rgba(), canvas().as_rgba());
    }
}
