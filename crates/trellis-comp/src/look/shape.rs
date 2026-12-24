//! Rounded rectangles, border rings and shadows as signed distances.
//!
//! Every shape is "how far is this pixel's centre from the edge", which gives antialiasing
//! (coverage falls from 1 to 0 across one pixel) and shadow falloff from one number. The
//! rounded-box distance is the well-known closed form (the distance to a box shrunk by the
//! radius, minus the radius). `look/shaders/*.frag` hold the same formulas in GLSL; change
//! both together, and `tests/look_gles.rs` compares them pixel by pixel.
//!
//! Coordinates are physical pixels; pixel `(x, y)` has its centre at `(x + 0.5, y + 0.5)`.

// Per-pixel code: plain `a * b + c` is what the GLSL copy does, and `mul_add` is a slow libm
// call on x86-64 without FMA.
#![allow(clippy::suboptimal_flops)]

use trellis_proto::Rect;

/// A pixel count as `f32` (exact up to 2^24, far beyond any output size).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub const fn px(v: u32) -> f32 {
    v as f32
}

/// A pixel position as `f32` (exact up to 2^24).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub const fn pos(v: i32) -> f32 {
    v as f32
}

/// `v` rounded up to whole pixels, `0` for anything negative or not finite.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn ceil_px(v: f32) -> u32 {
    v.ceil() as u32
}

/// A rectangle with circular corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundedRect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
    /// Corner radius, at most half the shorter side.
    pub radius: f32,
}

impl RoundedRect {
    /// `rect` with corners of `radius` pixels, limited to half its shorter side.
    #[must_use]
    pub fn new(rect: Rect, radius: u32) -> Self {
        let (w, h) = (px(rect.width), px(rect.height));
        Self {
            x: pos(rect.x),
            y: pos(rect.y),
            w,
            h,
            radius: px(radius).min(w / 2.0).min(h / 2.0),
        }
    }

    /// The shape `by` pixels further in on every side; its corners keep the same centres.
    #[must_use]
    pub fn inset(self, by: f32) -> Self {
        let by = by.min(self.w / 2.0).min(self.h / 2.0).max(0.0);
        Self {
            x: self.x + by,
            y: self.y + by,
            w: self.w - 2.0 * by,
            h: self.h - 2.0 * by,
            radius: (self.radius - by).max(0.0),
        }
    }

    /// Signed distance from point `(px, py)` to the edge: negative inside.
    #[must_use]
    pub fn distance(&self, px: f32, py: f32) -> f32 {
        let qx = (px - (self.x + self.w / 2.0)).abs() - self.w / 2.0 + self.radius;
        let qy = (py - (self.y + self.h / 2.0)).abs() - self.h / 2.0 + self.radius;
        let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
        qx.max(qy).min(0.0) + outside - self.radius
    }

    /// How much of the pixel centred at `(px, py)` the shape covers (`0..=1`).
    #[must_use]
    pub fn coverage(&self, px: f32, py: f32) -> f32 {
        (0.5 - self.distance(px, py)).clamp(0.0, 1.0)
    }
}

/// How strong a shadow of reach `size` is `distance` pixels outside its shape: 1 at (and
/// inside) the edge, falling smoothly to 0 at `size`.
#[must_use]
pub fn shadow_falloff(distance: f32, size: f32) -> f32 {
    let t = 1.0 - (distance / size.max(1.0)).clamp(0.0, 1.0);
    t * t * t
}

/// Position along a rectangle's top-left to bottom-right diagonal (`0..=1`), for gradients.
#[must_use]
pub fn diagonal(rect: Rect, x: f32, y: f32) -> f32 {
    let across = (x - pos(rect.x)) / px(rect.width.max(1));
    let down = (y - pos(rect.y)) / px(rect.height.max(1));
    f32::midpoint(across, down).clamp(0.0, 1.0)
}

/// `rect` grown by `by` pixels on every side.
#[must_use]
pub fn grow(rect: Rect, by: u32) -> Rect {
    let by_i32 = i32::try_from(by).unwrap_or(i32::MAX);
    Rect {
        x: rect.x.saturating_sub(by_i32),
        y: rect.y.saturating_sub(by_i32),
        width: rect.width.saturating_add(by.saturating_mul(2)),
        height: rect.height.saturating_add(by.saturating_mul(2)),
    }
}

/// `rect` shrunk by `by` pixels on every side (empty if there is nothing left).
#[must_use]
pub fn shrink(rect: Rect, by: u32) -> Rect {
    let by_i32 = i32::try_from(by).unwrap_or(i32::MAX);
    Rect {
        x: rect.x.saturating_add(by_i32),
        y: rect.y.saturating_add(by_i32),
        width: rect.width.saturating_sub(by.saturating_mul(2)),
        height: rect.height.saturating_sub(by.saturating_mul(2)),
    }
}

/// The part of `a` inside `b`, or `None` if they do not overlap.
#[must_use]
pub fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let end = |start: i32, len: u32| i64::from(start) + i64::from(len);
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = end(a.x, a.width).min(end(b.x, b.width));
    let bottom = end(a.y, a.height).min(end(b.y, b.height));
    let width = u32::try_from(right - i64::from(x)).ok()?;
    let height = u32::try_from(bottom - i64::from(y)).ok()?;
    (width > 0 && height > 0).then_some(Rect {
        x,
        y,
        width,
        height,
    })
}

/// `outer` without `hole`, as up to four rectangles that do not overlap.
#[must_use]
pub fn frame_regions(outer: Rect, hole: Rect) -> Vec<Rect> {
    let Some(hole) = intersect(outer, hole) else {
        return vec![outer];
    };
    let gap = |from: i32, to: i64| u32::try_from(to - i64::from(from)).unwrap_or(0);
    let hole_right = i64::from(hole.x) + i64::from(hole.width);
    let hole_bottom = i64::from(hole.y) + i64::from(hole.height);
    let right = i64::from(outer.x) + i64::from(outer.width);
    let bottom = i64::from(outer.y) + i64::from(outer.height);
    let below = i32::try_from(hole_bottom).unwrap_or(i32::MAX);
    let beside = i32::try_from(hole_right).unwrap_or(i32::MAX);
    [
        Rect {
            height: gap(outer.y, i64::from(hole.y)),
            ..outer
        },
        Rect {
            y: below,
            height: gap(below, bottom),
            ..outer
        },
        Rect {
            x: outer.x,
            y: hole.y,
            width: gap(outer.x, i64::from(hole.x)),
            height: hole.height,
        },
        Rect {
            x: beside,
            y: hole.y,
            width: gap(beside, right),
            height: hole.height,
        },
    ]
    .into_iter()
    .filter(|r| r.width > 0 && r.height > 0)
    .collect()
}

/// A rectangle inside `rect` that a border of `thickness` with corner `radius` never touches.
#[must_use]
pub fn ring_hole(rect: Rect, radius: u32, thickness: u32) -> Rect {
    // The square inscribed in a corner of radius r starts r * (1 - 1/sqrt 2) in.
    let corner = ceil_px(px(radius.saturating_sub(thickness)) * 0.293);
    shrink(rect, thickness.saturating_add(corner).saturating_add(1))
}

/// Splits what is visible of a rounded shape's bounding box into `(plain, corners)`: `plain`
/// is fully covered, `corners` hold every pixel that needs [`RoundedRect::coverage`].
#[must_use]
pub fn corner_split(clip: RoundedRect, visible: Rect) -> (Vec<Rect>, Vec<Rect>) {
    if clip.radius <= 0.0 {
        return (vec![visible], Vec::new());
    }
    let r = ceil_px(clip.radius);
    let bounds = clip_bounds(clip);
    let (r_i32, w, h) = (
        i32::try_from(r).unwrap_or(i32::MAX),
        bounds.width,
        bounds.height,
    );
    let mid_h = h.saturating_sub(r.saturating_mul(2));
    let mid_w = w.saturating_sub(r.saturating_mul(2));
    let far = |start: i32, len: u32, by: u32| {
        start.saturating_add(i32::try_from(len.saturating_sub(by)).unwrap_or(i32::MAX))
    };
    let (right, bottom) = (far(bounds.x, w, r), far(bounds.y, h, r));
    let part = |x, y, width, height| Rect {
        x,
        y,
        width,
        height,
    };
    let inner_x = bounds.x.saturating_add(r_i32);
    let plain = [
        part(bounds.x, bounds.y.saturating_add(r_i32), w, mid_h),
        part(inner_x, bounds.y, mid_w, r),
        part(inner_x, bottom, mid_w, r),
    ];
    // Corners wider than half the shape would overlap: treat the whole box as one corner.
    if r.saturating_mul(2) > w || r.saturating_mul(2) > h {
        return (Vec::new(), intersect(bounds, visible).into_iter().collect());
    }
    let corners = [
        part(bounds.x, bounds.y, r, r),
        part(right, bounds.y, r, r),
        part(bounds.x, bottom, r, r),
        part(right, bottom, r, r),
    ];
    let seen = |parts: &[Rect]| {
        parts
            .iter()
            .filter_map(|p| intersect(*p, visible))
            .collect::<Vec<_>>()
    };
    (seen(&plain), seen(&corners))
}

/// The whole-pixel bounding box of `clip` (its edges are always whole pixels here).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub const fn clip_bounds(clip: RoundedRect) -> Rect {
    Rect {
        x: clip.x.round() as i32,
        y: clip.y.round() as i32,
        width: ceil_px(clip.w),
        height: ceil_px(clip.h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10,
        y: 20,
        width: 100,
        height: 60,
    };

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn square_corners_cover_exactly_the_rectangle() {
        let shape = RoundedRect::new(RECT, 0);
        for (x, y, want) in [
            (10.5, 20.5, 1.0),
            (109.5, 79.5, 1.0),
            (9.5, 40.5, 0.0),
            (110.5, 40.5, 0.0),
            (50.5, 19.5, 0.0),
            (50.5, 80.5, 0.0),
        ] {
            assert!(close(shape.coverage(x, y), want), "{x},{y}");
        }
    }

    #[test]
    fn rounded_corners_cut_the_corner_and_nothing_else() {
        let shape = RoundedRect::new(RECT, 10);
        assert!(close(shape.coverage(10.5, 20.5), 0.0));
        // Straight edges between the corners are still whole.
        assert!(close(shape.coverage(60.5, 20.5), 1.0));
        assert!(close(shape.coverage(10.5, 50.5), 1.0));
        // Exactly on the arc: 10 px left of the corner's centre (20, 30).
        assert!(close(shape.distance(10.0, 30.0), 0.0));
        // Some pixel along the arc is partly covered (antialiased).
        let partial = (10..20_i32).any(|i| {
            let c = shape.coverage(pos(i) + 0.5, 22.5);
            c > 0.05 && c < 0.95
        });
        assert!(partial, "no antialiased pixel on the arc");
    }

    #[test]
    fn radius_is_limited_to_half_the_short_side() {
        assert!(close(RoundedRect::new(RECT, 500).radius, 30.0));
        let gone = RoundedRect::new(RECT, 10).inset(1000.0);
        assert!(gone.h >= 0.0 && gone.radius >= 0.0);
    }

    #[test]
    fn shadow_falls_from_one_to_zero() {
        assert!(close(shadow_falloff(-5.0, 20.0), 1.0));
        assert!(close(shadow_falloff(0.0, 20.0), 1.0));
        assert!(close(shadow_falloff(10.0, 20.0), 0.125));
        assert!(close(shadow_falloff(20.0, 20.0), 0.0));
        assert!(close(shadow_falloff(90.0, 20.0), 0.0));
        assert!(shadow_falloff(1.0, 0.0).is_finite());
    }

    fn area(rects: &[Rect]) -> u64 {
        rects
            .iter()
            .map(|r| u64::from(r.width) * u64::from(r.height))
            .sum()
    }

    fn overlaps(rects: &[Rect]) -> bool {
        rects.iter().enumerate().any(|(i, a)| {
            rects
                .iter()
                .skip(i + 1)
                .any(|b| intersect(*a, *b).is_some())
        })
    }

    #[test]
    fn frame_regions_tile_the_outside_exactly() {
        let hole = shrink(RECT, 7);
        let parts = frame_regions(RECT, hole);
        assert_eq!(parts.len(), 4);
        assert!(!overlaps(&parts));
        assert_eq!(area(&parts) + area(&[hole]), area(&[RECT]));
        assert!(parts.iter().all(|p| intersect(*p, hole).is_none()));
        // No hole inside: the whole rectangle.
        assert_eq!(frame_regions(RECT, shrink(RECT, 30)), vec![RECT]);
    }

    #[test]
    fn ring_hole_never_contains_a_border_pixel() {
        for (radius, thickness) in [(0, 1), (10, 2), (20, 4), (30, 1), (3, 8)] {
            let hole = ring_hole(RECT, radius, thickness);
            let inner = RoundedRect::new(RECT, radius).inset(px(thickness));
            for (x, y) in [
                (hole.x, hole.y),
                (
                    hole.x + i32::try_from(hole.width).unwrap_or(0) - 1,
                    hole.y + i32::try_from(hole.height).unwrap_or(0) - 1,
                ),
            ] {
                assert!(
                    close(inner.coverage(pos(x) + 0.5, pos(y) + 0.5), 1.0),
                    "radius {radius} thickness {thickness}"
                );
            }
        }
    }

    #[test]
    fn corner_split_covers_the_shape_once_and_keeps_partial_pixels_in_corners() {
        for radius in [0, 1, 10, 30] {
            let clip = RoundedRect::new(RECT, radius);
            let (plain, corners) = corner_split(clip, RECT);
            let all: Vec<Rect> = plain.iter().chain(&corners).copied().collect();
            assert!(!overlaps(&all), "radius {radius}");
            assert_eq!(area(&all), area(&[RECT]), "radius {radius}");
            for part in &plain {
                for y in part.y..part.y + i32::try_from(part.height).unwrap_or(0) {
                    for x in part.x..part.x + i32::try_from(part.width).unwrap_or(0) {
                        let c = clip.coverage(pos(x) + 0.5, pos(y) + 0.5);
                        assert!(close(c, 1.0), "radius {radius} at {x},{y}: {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn corner_split_keeps_only_what_is_visible() {
        let visible = Rect {
            x: 0,
            y: 0,
            width: 50,
            height: 50,
        };
        let (plain, corners) = corner_split(RoundedRect::new(RECT, 10), visible);
        assert_eq!(corners.len(), 1);
        assert_eq!(area(&plain) + area(&corners), 40 * 30);
    }

    #[test]
    fn diagonal_runs_corner_to_corner() {
        assert!(close(diagonal(RECT, 10.0, 20.0), 0.0));
        assert!(close(diagonal(RECT, 110.0, 80.0), 1.0));
        assert!(close(diagonal(RECT, 60.0, 50.0), 0.5));
    }
}
