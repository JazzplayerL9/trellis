//! Anti-aliased shapes the widgets need beyond [`Canvas`]'s rectangles: rings, polylines and
//! the area under a chart. Coordinates and sizes are buffer pixels.
//!
//! Coverage comes from the distance between a pixel's centre and the shape's edge, the method
//! [`Canvas::fill_rounded_rect`] uses for its corners.
//!
//! What runs once per pixel uses neither `mul_add` nor `round`: on a processor of the baseline
//! that packages are built for, both are calls into the C library instead of one instruction.

use std::ops::Range;

use egui::Color32;

use crate::canvas::Canvas;

/// A point in buffer pixels.
pub type Point = (f64, f64);

/// A ring gauge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    /// Centre.
    pub center: Point,
    /// Outer radius.
    pub radius: f64,
    /// Thickness of the band.
    pub thickness: f64,
    /// Filled share, clockwise from the top.
    pub fraction: f64,
}

/// `value` in `0.0..=1.0` as a coverage byte.
fn coverage(value: f64) -> u8 {
    // In range by the clamp; NaN casts to 0. The cast rounds down. See the module docs.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::suboptimal_flops
    )]
    let byte = (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    byte
}

/// The columns and rows of the canvas's clip between two corners.
fn pixels(canvas: &Canvas<'_>, (x0, y0): Point, (x1, y1): Point) -> (Range<u32>, Range<u32>) {
    let within = |v: f64, from: u32, to: u32| {
        // In range by the limits; NaN gives `from`.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = v.max(f64::from(from)).min(f64::from(to)) as u32;
        whole
    };
    let clip = canvas.clip();
    if clip.is_empty() {
        return (0..0, 0..0);
    }
    (
        within(x0.floor(), clip.x0, clip.x1)..within(x1.ceil(), clip.x0, clip.x1),
        within(y0.floor(), clip.y0, clip.y1)..within(y1.ceil(), clip.y0, clip.y1),
    )
}

/// The middle of the pixel at `v`.
fn center(v: u32) -> f64 {
    f64::from(v) + 0.5
}

/// A line from one point to another that is asked for its distance from many pixels.
struct Segment {
    a: Point,
    along: Point,
    /// One divided by the square of its length, or 0 for a single point.
    per_length: f64,
}

impl Segment {
    fn new(a: Point, b: Point) -> Self {
        let along = (b.0 - a.0, b.1 - a.1);
        let length = along.0.mul_add(along.0, along.1 * along.1);
        let per_length = if length > 0.0 { length.recip() } else { 0.0 };
        Self {
            a,
            along,
            per_length,
        }
    }

    /// The square of the distance from `p`, which needs no root.
    #[allow(clippy::suboptimal_flops, reason = "see the module docs")]
    fn distance_squared(&self, p: Point) -> f64 {
        let (x, y) = (p.0 - self.a.0, p.1 - self.a.1);
        let t = ((x * self.along.0 + y * self.along.1) * self.per_length).clamp(0.0, 1.0);
        let (x, y) = (x - t * self.along.0, y - t * self.along.1);
        x * x + y * y
    }
}

impl Ring {
    /// Draws the whole band in `track` and the filled part, with round ends, in `fill`.
    pub fn draw(&self, canvas: &mut Canvas<'_>, track: Color32, fill: Color32) {
        let middle = self.radius - self.thickness / 2.0;
        let half = self.thickness / 2.0;
        let (cx, cy) = self.center;
        let fraction = self.fraction.clamp(0.0, 1.0);
        let end = fraction * std::f64::consts::TAU;
        let on_circle = |angle: f64| {
            (
                angle.sin().mul_add(middle, cx),
                angle.cos().mul_add(-middle, cy),
            )
        };
        let caps = [on_circle(0.0), on_circle(end)];
        let reach = self.radius + 1.0;
        // Beyond these, squared, a pixel is outside the band for certain.
        let inner = (middle - half - 1.0).max(0.0).powi(2);
        let outer = reach.powi(2);
        let (columns, rows) = pixels(canvas, (cx - reach, cy - reach), (cx + reach, cy + reach));
        for y in rows {
            for x in columns.clone() {
                let p = (center(x), center(y));
                let (dx, dy) = (p.0 - cx, p.1 - cy);
                #[allow(clippy::suboptimal_flops, reason = "see the module docs")]
                let away = dx * dx + dy * dy;
                if away < inner || away > outer {
                    continue;
                }
                let band = half - (away.sqrt() - middle).abs() + 0.5;
                if band <= 0.0 {
                    continue;
                }
                let filled = if fraction <= 0.0 {
                    0.0
                } else if fraction >= 1.0 || dx.atan2(-dy).rem_euclid(std::f64::consts::TAU) <= end
                {
                    1.0
                } else {
                    caps.iter()
                        .map(|cap| half - (p.0 - cap.0).hypot(p.1 - cap.1) + 0.5)
                        .fold(0.0, f64::max)
                };
                let (x, y) = (i64::from(x), i64::from(y));
                canvas.blend(x, y, track, coverage(band));
                canvas.blend(x, y, fill, coverage(band.min(1.0) * filled.min(1.0)));
            }
        }
    }
}

/// Draws a line of `width` through `points`, with round joints and ends.
pub fn polyline(canvas: &mut Canvas<'_>, points: &[Point], width: f64, color: Color32) {
    let half = width / 2.0;
    let reach = half + 1.0;
    let (mut from, mut to) = (
        (f64::INFINITY, f64::INFINITY),
        (f64::NEG_INFINITY, f64::NEG_INFINITY),
    );
    for p in points {
        from = (from.0.min(p.0 - reach), from.1.min(p.1 - reach));
        to = (to.0.max(p.0 + reach), to.1.max(p.1 + reach));
    }
    let (columns, rows) = pixels(canvas, from, to);
    let wide = columns.len();
    if wide == 0 {
        return;
    }
    // Collected first, so that nothing is drawn twice where segments meet. Each segment looks
    // only at the pixels around itself; the nearest one decides.
    let mut covers = vec![0_u8; wide * rows.len()];
    let touched = (half + 0.5).powi(2);
    for [a, b] in points.array_windows::<2>() {
        let segment = Segment::new(*a, *b);
        let (xs, ys) = pixels(
            canvas,
            (a.0.min(b.0) - reach, a.1.min(b.1) - reach),
            (a.0.max(b.0) + reach, a.1.max(b.1) + reach),
        );
        let skip = usize::try_from(xs.start.saturating_sub(columns.start)).unwrap_or(0);
        for y in ys {
            let row = usize::try_from(y.saturating_sub(rows.start)).unwrap_or(0) * wide + skip;
            let Some(row) = covers.get_mut(row..) else {
                continue;
            };
            for (most, x) in row.iter_mut().zip(xs.clone()) {
                let away = segment.distance_squared((center(x), center(y)));
                // Also false for what is not a number.
                if away < touched {
                    *most = coverage(half - away.sqrt() + 0.5).max(*most);
                }
            }
        }
    }
    for (row, y) in covers.chunks(wide).zip(rows) {
        for (cover, x) in row.iter().zip(columns.clone()) {
            canvas.blend(i64::from(x), i64::from(y), color, *cover);
        }
    }
}

/// Fills the area between a left-to-right line through `points` and `floor`.
pub fn area(canvas: &mut Canvas<'_>, points: &[Point], floor: f64, color: Color32) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let top = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let (columns, rows) = pixels(canvas, (first.0, top), (last.0, floor));
    for x in columns {
        // Where the line is depends on the column alone.
        let at = center(x);
        let line = points
            .array_windows::<2>()
            .find(|[a, b]| a.0 <= at && at <= b.0)
            .map(|[a, b]| {
                let t = (at - a.0) / (b.0 - a.0).max(f64::EPSILON);
                t.mul_add(b.1 - a.1, a.1)
            });
        let Some(line) = line else { continue };
        for y in rows.clone() {
            let cover = coverage(center(y) - line + 0.5);
            canvas.blend(i64::from(x), i64::from(y), color, cover);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Color32 = Color32::from_rgb(255, 0, 0);
    const TRACK: Color32 = Color32::from_rgb(0, 0, 255);

    fn segment_distance(p: Point, a: Point, b: Point) -> f64 {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.mul_add(dx, dy * dy);
        let t = if length > 0.0 {
            ((p.0 - a.0).mul_add(dx, (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p.0 - t.mul_add(dx, a.0)).hypot(p.1 - t.mul_add(dy, a.1))
    }

    fn all_pixels(canvas: &Canvas<'_>) -> Vec<(i64, i64, Point)> {
        let (w, h) = (canvas.width(), canvas.height());
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| (i64::from(x), i64::from(y), (center(x), center(y))))
            .collect()
    }

    /// The most by which a byte of one differs from the other.
    fn furthest(a: &[u8], b: &[u8]) -> Option<u8> {
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max()
    }

    /// The ring as first written: every pixel measures its distance and its angle.
    fn ring_plainly(ring: &Ring, canvas: &mut Canvas<'_>) {
        let half = ring.thickness / 2.0;
        let middle = ring.radius - half;
        let end = ring.fraction * std::f64::consts::TAU;
        let on_circle = |angle: f64| {
            let (sin, cos) = angle.sin_cos();
            (
                middle.mul_add(sin, ring.center.0),
                middle.mul_add(-cos, ring.center.1),
            )
        };
        for (x, y, p) in all_pixels(canvas) {
            let (dx, dy) = (p.0 - ring.center.0, p.1 - ring.center.1);
            let band = half - (dx.hypot(dy) - middle).abs() + 0.5;
            let angle = dx.atan2(-dy).rem_euclid(std::f64::consts::TAU);
            let cap = |at: Point| half - (p.0 - at.0).hypot(p.1 - at.1) + 0.5;
            let filled = if ring.fraction <= 0.0 {
                0.0
            } else if angle <= end {
                1.0
            } else {
                cap(on_circle(0.0)).max(cap(on_circle(end))).max(0.0)
            };
            canvas.blend(x, y, TRACK, coverage(band));
            canvas.blend(x, y, INK, coverage(band.clamp(0.0, 1.0) * filled.min(1.0)));
        }
    }

    #[test]
    fn a_ring_looks_as_if_every_pixel_measured_its_angle() {
        for fraction in [0.0, 0.01, 0.3, 0.5, 0.77, 0.99, 1.0] {
            for (radius, thickness) in [(18.0, 6.0), (11.3, 2.5), (6.0, 12.0), (30.0, 4.0)] {
                let ring = Ring {
                    center: (20.0, 19.5),
                    radius,
                    thickness,
                    fraction,
                };
                let (mut fast, mut plain) = (vec![90_u8; 6400], vec![90_u8; 6400]);
                ring.draw(&mut Canvas::new(&mut fast, 40, 40), TRACK, INK);
                ring_plainly(&ring, &mut Canvas::new(&mut plain, 40, 40));
                let most = furthest(&fast, &plain);
                assert!(most.is_some_and(|most| most <= 1), "{most:?} for {ring:?}");
            }
        }
    }

    /// The line and the area as first written: every pixel asks every segment. Slow, and what
    /// the faster ones must look like.
    fn plainly(canvas: &mut Canvas<'_>, points: &[Point], width: f64, floor: f64) {
        let mut marks = Vec::new();
        for (x, y, p) in all_pixels(canvas) {
            let under = points
                .array_windows::<2>()
                .find(|[a, b]| a.0 <= p.0 && p.0 <= b.0)
                .map(|[a, b]| ((p.0 - a.0) / (b.0 - a.0)).mul_add(b.1 - a.1, a.1))
                .filter(|_| p.1 < floor)
                .map_or(0, |line| coverage(p.1 - line + 0.5));
            let distance = points
                .array_windows::<2>()
                .map(|[a, b]| segment_distance(p, *a, *b))
                .fold(f64::INFINITY, f64::min);
            let on = coverage(width / 2.0 - distance + 0.5);
            marks.push((x, y, under, on));
        }
        for (x, y, under, on) in marks {
            canvas.blend(x, y, TRACK, under);
            canvas.blend(x, y, INK, on);
        }
    }

    #[test]
    fn a_chart_looks_as_if_every_pixel_asked_every_segment() {
        let points: Vec<Point> = (0..60_u32)
            .map(|i| {
                (
                    f64::from(i).mul_add(2.3, 4.0),
                    22.0_f64.mul_add((f64::from(i) * 0.9).sin(), 30.0),
                )
            })
            .collect();
        let size = 150 * 70 * 4;
        for width in [1.0, 3.0, 4.5] {
            let (mut fast, mut plain) = (vec![90_u8; size], vec![90_u8; size]);
            let mut canvas = Canvas::new(&mut fast, 150, 70);
            area(&mut canvas, &points, 60.0, TRACK);
            polyline(&mut canvas, &points, width, INK);
            plainly(&mut Canvas::new(&mut plain, 150, 70), &points, width, 60.0);
            let most = furthest(&fast, &plain);
            // One step of 255 for the rounding of the two ways to interpolate.
            assert!(most.is_some_and(|most| most <= 1), "{most:?} at {width}");
        }
    }

    fn drawn(draw: impl Fn(&mut Canvas<'_>)) -> impl Fn(u32, u32) -> Option<[u8; 4]> {
        let mut pixels = vec![0_u8; 40 * 40 * 4];
        draw(&mut Canvas::new(&mut pixels, 40, 40));
        move |x, y| Canvas::new(&mut pixels.clone(), 40, 40).pixel(x, y)
    }

    const RED: Option<[u8; 4]> = Some([0, 0, 255, 255]);
    const BLUE: Option<[u8; 4]> = Some([255, 0, 0, 255]);
    const CLEAR: Option<[u8; 4]> = Some([0, 0, 0, 0]);

    #[test]
    fn a_ring_fills_clockwise_from_the_top() {
        let ring = |fraction| Ring {
            center: (20.0, 20.0),
            radius: 18.0,
            thickness: 6.0,
            fraction,
        };
        let at = drawn(|c| ring(0.5).draw(c, TRACK, INK));
        assert_eq!(at(35, 20), RED, "right half");
        assert_eq!(at(4, 20), BLUE, "left half");
        assert_eq!(at(20, 20), CLEAR, "hollow");
        assert_eq!(at(0, 0), CLEAR);
        let empty = drawn(|c| ring(0.0).draw(c, TRACK, INK));
        assert_eq!((empty(35, 20), empty(20, 4)), (BLUE, BLUE));
        let full = drawn(|c| ring(7.0).draw(c, TRACK, INK));
        assert_eq!((full(4, 20), full(16, 4)), (RED, RED));
        let _pixels = drawn(|c| ring(f64::NAN).draw(c, TRACK, INK));
    }

    #[test]
    fn a_line_and_the_area_under_it() {
        let points = [(5.0, 30.0), (20.0, 10.0), (35.0, 30.0)];
        let at = drawn(|c| polyline(c, &points, 3.0, INK));
        assert_eq!(at(20, 11), RED);
        assert_eq!(at(20, 25), CLEAR);
        let at = drawn(|c| area(c, &points, 35.0, INK));
        assert_eq!(at(20, 25), RED);
        assert_eq!(at(20, 5), CLEAR);
        assert_eq!(at(2, 32), CLEAR, "left of the line");
        assert_eq!(at(20, 36), CLEAR, "below the floor");
        let _pixels = drawn(|c| {
            polyline(c, &[], 3.0, INK);
            area(c, &[], 3.0, INK);
            polyline(c, &[(f64::NAN, 1.0), (1e300, -1e300)], 3.0, INK);
        });
    }
}
