//! Anti-aliased shapes the widgets need beyond [`Canvas`]'s rectangles: rings, polylines and
//! the area under a chart. Coordinates and sizes are buffer pixels.
//!
//! Coverage comes from the distance between a pixel's centre and the shape's edge, the method
//! [`Canvas::fill_rounded_rect`] uses for its corners.

use std::collections::BTreeMap;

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
    // In range by the clamp; NaN casts to 0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let byte = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    byte
}

/// Calls `visit` with every pixel of the canvas between two corners, and its centre.
fn pixels(
    canvas: &Canvas<'_>,
    (x0, y0): Point,
    (x1, y1): Point,
    visit: &mut dyn FnMut(i64, i64, Point),
) {
    let clip = |v: f64, max: u32| {
        // In range by the clamp; NaN casts to 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = v.clamp(0.0, f64::from(max)) as u32;
        whole
    };
    let (w, h) = (canvas.width(), canvas.height());
    for y in clip(y0.floor(), h)..clip(y1.ceil(), h) {
        for x in clip(x0.floor(), w)..clip(x1.ceil(), w) {
            let center = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            visit(i64::from(x), i64::from(y), center);
        }
    }
}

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
        let mut marks = Vec::new();
        pixels(
            canvas,
            (cx - reach, cy - reach),
            (cx + reach, cy + reach),
            &mut |x, y, p| {
                let (dx, dy) = (p.0 - cx, p.1 - cy);
                let band = half - (dx.hypot(dy) - middle).abs() + 0.5;
                if band <= 0.0 {
                    return;
                }
                let angle = dx.atan2(-dy).rem_euclid(std::f64::consts::TAU);
                let filled = if fraction <= 0.0 {
                    0.0
                } else if fraction >= 1.0 || angle <= end {
                    1.0
                } else {
                    caps.iter()
                        .map(|cap| half - (p.0 - cap.0).hypot(p.1 - cap.1) + 0.5)
                        .fold(0.0, f64::max)
                };
                marks.push((
                    x,
                    y,
                    coverage(band),
                    coverage(band.min(1.0) * filled.min(1.0)),
                ));
            },
        );
        for (x, y, band, filled) in marks {
            canvas.blend(x, y, track, band);
            canvas.blend(x, y, fill, filled);
        }
    }
}

/// Draws a line of `width` through `points`, with round joints and ends.
pub fn polyline(canvas: &mut Canvas<'_>, points: &[Point], width: f64, color: Color32) {
    let half = width / 2.0;
    let reach = half + 1.0;
    // Collected first, so that nothing is drawn twice where segments meet.
    // Each segment looks only at the pixels around itself; the nearest one decides.
    let mut covers: BTreeMap<(i64, i64), u8> = BTreeMap::new();
    for [a, b] in points.array_windows::<2>() {
        let from = (a.0.min(b.0) - reach, a.1.min(b.1) - reach);
        let to = (a.0.max(b.0) + reach, a.1.max(b.1) + reach);
        pixels(canvas, from, to, &mut |x, y, p| {
            let cover = coverage(half - segment_distance(p, *a, *b) + 0.5);
            if cover > 0 {
                let most = covers.entry((y, x)).or_default();
                *most = cover.max(*most);
            }
        });
    }
    for ((y, x), cover) in covers {
        canvas.blend(x, y, color, cover);
    }
}

/// Fills the area between a left-to-right line through `points` and `floor`.
pub fn area(canvas: &mut Canvas<'_>, points: &[Point], floor: f64, color: Color32) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let top = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    // Where the line is depends on the column alone.
    let lines: Vec<Option<f64>> = (0..canvas.width())
        .map(|x| {
            let x = f64::from(x) + 0.5;
            points
                .array_windows::<2>()
                .find(|[a, b]| a.0 <= x && x <= b.0)
                .map(|[a, b]| {
                    let t = (x - a.0) / (b.0 - a.0).max(f64::EPSILON);
                    t.mul_add(b.1 - a.1, a.1)
                })
        })
        .collect();
    let mut marks = Vec::new();
    pixels(canvas, (first.0, top), (last.0, floor), &mut |x, y, p| {
        let line = usize::try_from(x).ok().and_then(|x| *lines.get(x)?);
        if let Some(line) = line {
            marks.push((x, y, coverage(p.1 - line + 0.5)));
        }
    });
    for (x, y, cover) in marks {
        canvas.blend(x, y, color, cover);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Color32 = Color32::from_rgb(255, 0, 0);
    const TRACK: Color32 = Color32::from_rgb(0, 0, 255);

    /// The line and the area as first written: every pixel asks every segment. Slow, and what
    /// the faster ones must look like.
    fn plainly(canvas: &mut Canvas<'_>, points: &[Point], width: f64, floor: f64) {
        let whole = (f64::from(canvas.width()), f64::from(canvas.height()));
        let mut marks = Vec::new();
        pixels(canvas, (0.0, 0.0), whole, &mut |x, y, p| {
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
            marks.push((x, y, under, coverage(width / 2.0 - distance + 0.5)));
        });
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
            let most = fast.iter().zip(&plain).map(|(a, b)| a.abs_diff(*b)).max();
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
