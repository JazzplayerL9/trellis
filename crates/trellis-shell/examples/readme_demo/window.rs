//! Made-up programs for the clips: a slicer, a browser and a CAD program that are one picture
//! each, drawn here. They resemble no real program and show nothing of anyone's.
//!
//! Each is a `foot` that runs this program, which draws the picture in the size of the window
//! as a sixel image.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::thread;
use std::time::Duration;

use trellis_draw::Color32;
use trellis_draw::canvas::Canvas;
use trellis_draw::text::TextRenderer;

use crate::AnyError;

/// A program of the clips.
#[derive(Debug, Clone, Copy)]
pub struct App {
    /// Its app id, and the name of its desktop entry.
    pub id: &'static str,
    /// The title of its window.
    pub title: &'static str,
    /// Its background, for the edge that the picture leaves free.
    back: Color32,
    draw: fn(&mut Paper<'_>),
}

/// All of them.
pub const APPS: [App; 3] = [
    App {
        id: "slicer",
        title: "Slicer",
        back: Color32::from_rgb(0x2a, 0x2d, 0x32),
        draw: slicer,
    },
    App {
        id: "browser",
        title: "Browser",
        back: Color32::from_rgb(0xf6, 0xf5, 0xf1),
        draw: browser,
    },
    App {
        id: "cad",
        title: "CAD",
        back: Color32::from_rgb(0x1b, 0x26, 0x33),
        draw: cad,
    },
];

/// The app with this id.
pub fn app(id: &str) -> Result<App, AnyError> {
    let found = APPS.into_iter().find(|app| app.id == id);
    found.ok_or_else(|| format!("no app {id:?}").into())
}

impl App {
    /// The command line that opens it; `me` is this program.
    pub fn command(&self, me: &str) -> Vec<String> {
        let [r, g, b, _] = self.back.to_array();
        [
            "foot",
            "--app-id",
            self.id,
            "--title",
            self.title,
            "-o",
            "locked-title=yes",
            "-o",
            "font=monospace:pixelsize=5",
            "-o",
            "pad=0x0",
            "-o",
            "resize-delay-ms=0",
            "-o",
            &format!("colors-dark.background={r:02x}{g:02x}{b:02x}"),
            me,
            "window",
            self.id,
        ]
        .map(str::to_owned)
        .to_vec()
    }
}

/// Shows the app `id` in the terminal this runs in, until that is closed.
///
/// # Errors
/// If the terminal is gone.
pub fn show(id: &str) -> Result<(), AnyError> {
    let app = app(id)?;
    let text = TextRenderer::system("sans-serif");
    let mut out = std::io::stdout();
    // No cursor, and pictures start at the top left and scroll nothing.
    write!(out, "\x1b[?25l\x1b[?80h")?;
    let mut last = (0, 0);
    loop {
        let size = rustix::termios::tcgetwinsize(&out)?;
        let size = (u32::from(size.ws_xpixel), u32::from(size.ws_ypixel));
        if size != last && size.0 > 0 && size.1 > 0 {
            last = size;
            let mut pixels = vec![0; usize::try_from(size.0 * size.1 * 4)?];
            let mut canvas = Canvas::new(&mut pixels, size.0, size.1);
            canvas.fill_rect(0, 0, size.0, size.1, app.back);
            (app.draw)(&mut Paper {
                canvas,
                text: &text,
                w: size.0,
                h: size.1,
            });
            // Shown in one go.
            write!(
                out,
                "\x1b[?2026h\x1b[2J{}\x1b[?2026l",
                sixel(&pixels, size.0)
            )?;
            out.flush()?;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

/// `pixels` (`[B, G, R, A]`, opaque) as a sixel image.
fn sixel(pixels: &[u8], width: u32) -> String {
    let width = usize::try_from(width).unwrap_or(1);
    let all = pixels.as_chunks::<4>().0;
    // A sixel colour is in percent, and foot knows 1024 of them.
    let mut step = 1;
    let (colors, dots) = loop {
        let percent = |v: u8| (u32::from(v) * 100 / 255).div_ceil(step) * step;
        let mut colors = BTreeMap::new();
        let dots: Vec<usize> = all
            .iter()
            .map(|[b, g, r, _]| {
                let next = colors.len();
                let color = (percent(*r), percent(*g), percent(*b));
                *colors.entry(color).or_insert(next)
            })
            .collect();
        if colors.len() <= 1000 {
            break (colors, dots);
        }
        step += 1;
    };
    let mut out = format!("\x1bP0;1q\"1;1;{width};{}", dots.len() / width);
    for ((r, g, b), number) in &colors {
        let _ = write!(
            out,
            "#{number};2;{};{};{}",
            r.min(&100),
            g.min(&100),
            b.min(&100)
        );
    }
    for band in dots.chunks(width * 6) {
        // For each colour: which of the six dots of each column have it.
        let mut masks: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        for (at, color) in band.iter().enumerate() {
            let mask = masks.entry(*color).or_insert_with(|| vec![0; width]);
            if let Some(column) = mask.get_mut(at % width) {
                *column |= 1 << (at / width);
            }
        }
        for (color, mask) in masks {
            let _ = write!(out, "#{color}");
            for run in mask.chunk_by(|a, b| a == b) {
                let dot = char::from(b'?' + run.first().unwrap_or(&0));
                let _ = write!(out, "!{}{dot}", run.len());
            }
            out.push('$');
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

/// A picture that is being drawn.
struct Paper<'a> {
    canvas: Canvas<'a>,
    text: &'a TextRenderer,
    w: u32,
    h: u32,
}

/// Whole pixels; everything here is small and not negative.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a place in a window"
)]
const fn px(v: f32) -> u32 {
    v.max(0.0) as u32
}

#[expect(clippy::cast_precision_loss, reason = "a place in a window")]
const fn real(v: u32) -> f32 {
    v as f32
}

/// `part` of the way from `a` to `b`.
fn mix(a: Color32, b: Color32, part: f32) -> Color32 {
    a.lerp_to_gamma(b, part.clamp(0.0, 1.0))
}

impl Paper<'_> {
    fn card(&mut self, x: u32, y: u32, w: u32, h: u32, color: Color32) {
        self.canvas.fill_rounded_rect(x, y, w, h, 5.0, color);
    }

    fn write(&mut self, x: u32, y: u32, text: &str, size: f32, color: Color32) {
        self.text.draw(&mut self.canvas, x, y, text, size, color);
    }

    /// Fills a shape with smooth edges: each pixel is looked at in four places.
    fn shape(&mut self, points: &[(f32, f32)], color: Color32) {
        let range = |values: &mut dyn Iterator<Item = f32>, end: u32| {
            let (low, high) = values.fold((f32::MAX, f32::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            });
            px(low)..px(high + 1.0).min(end)
        };
        let across = range(&mut points.iter().map(|p| p.0), self.w);
        let down = range(&mut points.iter().map(|p| p.1), self.h);
        for y in down {
            // Where the outline crosses the two lines through this row.
            let crossings = [0.25, 0.75].map(|part| {
                let y = real(y) + part;
                let ends = points.iter().zip(points.iter().cycle().skip(1));
                let mut at: Vec<f32> = ends
                    .filter(|(a, b)| (a.1 > y) != (b.1 > y))
                    .map(|(a, b)| ((y - a.1) / (b.1 - a.1)).mul_add(b.0 - a.0, a.0))
                    .collect();
                at.sort_by(f32::total_cmp);
                at
            });
            for x in across.clone() {
                let hits = crossings
                    .iter()
                    .flat_map(|at| [0.25, 0.75].map(|part| (at, real(x) + part)))
                    .filter(|(at, x)| at.partition_point(|c| c <= x) % 2 == 1)
                    .count();
                if hits > 0 {
                    let cover = u8::try_from(hits * 255 / 4).unwrap_or(255);
                    self.canvas.blend(x.into(), y.into(), color, cover);
                }
            }
        }
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), thick: f32, color: Color32) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let part = thick / 2.0 / dx.hypot(dy).max(0.01);
        let (dx, dy) = (dy * part, -dx * part);
        self.shape(
            &[
                (from.0 + dx, from.1 + dy),
                (to.0 + dx, to.1 + dy),
                (to.0 - dx, to.1 - dy),
                (from.0 - dx, from.1 - dy),
            ],
            color,
        );
    }
}

/// An ellipse around `(x, y)`.
fn ellipse(x: f32, y: f32, across: f32, down: f32) -> Vec<(f32, f32)> {
    (0..48_u8)
        .map(|i| {
            let (sin, cos) = (f32::from(i) * std::f32::consts::TAU / 48.0).sin_cos();
            (across.mul_add(cos, x), down.mul_add(sin, y))
        })
        .collect()
}

/// A place in space as seen from a corner above: `x` goes right and down, `y` left and down.
struct View {
    x: f32,
    y: f32,
    unit: f32,
}

impl View {
    fn at(&self, x: f32, y: f32, z: f32) -> (f32, f32) {
        (
            (x - y).mul_add(self.unit * 0.87, self.x),
            (f32::midpoint(x, y) - z).mul_add(self.unit, self.y),
        )
    }
}

/// A panel at the side with `rows`, if there is room. Returns the width left of it.
fn side_panel(paper: &mut Paper<'_>, title: &str, rows: &[&str], back: Color32) -> f32 {
    const WIDTH: u32 = 150;
    if paper.w < 380 {
        return real(paper.w);
    }
    let left = paper.w - WIDTH;
    paper.canvas.fill_rect(left, 0, WIDTH, paper.h, back);
    let ink = Color32::from_rgb(0xe8, 0xea, 0xec);
    paper.write(left + 14, 26, title, 14.0, ink);
    for (row, y) in rows.iter().zip((40..).step_by(28)) {
        paper.card(left + 10, y, WIDTH - 20, 23, mix(back, ink, 0.09));
        paper.write(left + 18, y + 16, row, 11.5, mix(back, ink, 0.75));
    }
    real(left)
}

/// A vase on a printer's bed.
fn slicer(paper: &mut Paper<'_>) {
    let rows = [
        "Layer 0.2 mm",
        "Infill 15 %",
        "Walls 3",
        "Supports off",
        "Filament ASA",
    ];
    let wide = side_panel(paper, "Print", &rows, Color32::from_rgb(0x20, 0x23, 0x27));
    let high = real(paper.h);
    let unit = (wide / 1.9).min(high / 1.55);
    let bed = View {
        x: wide / 2.0,
        y: unit.mul_add(-0.5, unit.mul_add(0.27, high * 0.5)),
        unit,
    };
    let plate = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(x, y)| bed.at(x, y, 0.0));
    paper.shape(&plate, Color32::from_rgb(0x3b, 0x40, 0x47));
    for i in 0..=10_u8 {
        let at = f32::from(i) / 10.0;
        let ink = Color32::from_rgb(0x55, 0x5c, 0x65);
        paper.line(bed.at(at, 0.0, 0.0), bed.at(at, 1.0, 0.0), 1.0, ink);
        paper.line(bed.at(0.0, at, 0.0), bed.at(1.0, at, 0.0), 1.0, ink);
    }
    let (dark, light) = (
        Color32::from_rgb(0xb4, 0x4f, 0x1c),
        Color32::from_rgb(0xff, 0xa2, 0x4d),
    );
    let layers = 44_u8;
    for layer in 0..=layers {
        let z = f32::from(layer) / f32::from(layers);
        let radius = unit * z.mul_add(5.2, 0.5).sin().mul_add(0.055, 0.2);
        let (x, y) = bed.at(0.5, 0.5, z * 0.72);
        let tone = if layer % 2 == 0 { 0.0 } else { 0.22 };
        let color = mix(dark, light, z.mul_add(0.6, tone));
        paper.shape(&ellipse(x, y, radius, radius * 0.55), color);
        if layer == layers {
            let inside = Color32::from_rgb(0x6b, 0x2d, 0x10);
            paper.shape(&ellipse(x, y, radius * 0.86, radius * 0.45), inside);
        }
    }
    if paper.w >= 380 && paper.h > 240 {
        let (x, y) = (paper.w - 140, paper.h - 44);
        paper.card(x, y, 130, 30, Color32::from_rgb(0x2f, 0x9e, 0x6b));
        paper.write(x + 48, y + 20, "Slice", 14.0, Color32::WHITE);
    }
}

/// A page about a walk in the mountains.
fn browser(paper: &mut Paper<'_>) {
    let (w, h) = (paper.w, paper.h);
    let ink = Color32::from_rgb(0x2c, 0x33, 0x3a);
    paper
        .canvas
        .fill_rect(0, 0, w, 38, Color32::from_rgb(0xdd, 0xdf, 0xe0));
    paper.card(12, 7, w.saturating_sub(24), 24, Color32::WHITE);
    paper.write(24, 24, "example.org/walks/three-lakes", 12.5, ink);

    // The picture: sky, sun, three ranges.
    let tall = (h.saturating_sub(38) * 9 / 20).max(60);
    let (high, low) = (
        Color32::from_rgb(0x5b, 0x8f, 0xc7),
        Color32::from_rgb(0xfb, 0xd9, 0xa8),
    );
    for y in 0..tall {
        let color = mix(high, low, real(y) / real(tall));
        paper.canvas.fill_rect(0, 38 + y, w, 1, color);
    }
    let (wide, tall) = (real(w), real(tall));
    let sun = ellipse(wide * 0.74, tall.mul_add(0.42, 38.0), 21.0, 21.0);
    paper.shape(&sun, Color32::from_rgb(0xff, 0xf3, 0xd0));
    let ranges: [(&[f32], Color32); 3] = [
        (
            &[0.6, 0.3, 0.5, 0.22, 0.48, 0.34, 0.55],
            Color32::from_rgb(0x8d, 0x9f, 0xc0),
        ),
        (
            &[0.5, 0.68, 0.42, 0.66, 0.5, 0.72, 0.46],
            Color32::from_rgb(0x55, 0x74, 0x8c),
        ),
        (
            &[0.85, 0.7, 0.84, 0.76, 0.9, 0.72, 0.82],
            Color32::from_rgb(0x2f, 0x52, 0x4d),
        ),
    ];
    for (tops, color) in ranges {
        let mut outline = vec![(wide, tall + 38.0), (0.0, tall + 38.0)];
        for (top, i) in tops.iter().zip(0_u8..) {
            outline.push((wide * f32::from(i) / 6.0, tall.mul_add(*top, 38.0)));
        }
        paper.shape(&outline, color);
    }

    let top = 38 + px(tall);
    paper.write(24, top + 38, "A walk past three lakes", 22.0, ink);
    let grey = Color32::from_rgb(0xcf, 0xd0, 0xcd);
    let room = w.saturating_sub(48).min(620);
    for (y, part) in (top + 56..h.saturating_sub(16))
        .step_by(18)
        .zip([97, 92, 99, 61, 0, 95, 98, 90, 96, 44, 0, 93, 99, 72])
    {
        if part > 0 {
            paper.card(24, y, room * part / 100, 9, grey);
        }
    }
}

/// A bracket with two holes.
fn cad(paper: &mut Paper<'_>) {
    let back = Color32::from_rgb(0x1b, 0x26, 0x33);
    let (wide, high) = (real(paper.w), real(paper.h));
    for at in (0..paper.w.max(paper.h)).step_by(24) {
        let color = Color32::from_rgb(0x24, 0x31, 0x40);
        paper.line((real(at), 0.0), (real(at), high), 1.0, color);
        paper.line((0.0, real(at)), (wide, real(at)), 1.0, color);
    }
    let rows = ["Sketch 1", "Extrude 1", "Sketch 2", "Extrude 2", "Hole x 2"];
    let wide = side_panel(paper, "Bracket", &rows, mix(back, Color32::BLACK, 0.25));
    let unit = (wide / 2.5).min(high / 2.15);
    let view = View {
        x: unit.mul_add(-0.17, wide / 2.0),
        y: unit.mul_add(-0.22, high / 2.0),
        unit,
    };
    let (top, left, right) = (
        Color32::from_rgb(0x9c, 0xcb, 0xe8),
        Color32::from_rgb(0x4d, 0x86, 0xad),
        Color32::from_rgb(0x35, 0x65, 0x8a),
    );
    let mut block = |(x0, x1): (f32, f32), (y0, y1): (f32, f32), (z0, z1): (f32, f32)| {
        let faces = [
            (
                [(x0, y0, z1), (x1, y0, z1), (x1, y1, z1), (x0, y1, z1)],
                top,
            ),
            (
                [(x0, y1, z1), (x1, y1, z1), (x1, y1, z0), (x0, y1, z0)],
                left,
            ),
            (
                [(x1, y0, z1), (x1, y1, z1), (x1, y1, z0), (x1, y0, z0)],
                right,
            ),
        ];
        for (corners, color) in faces {
            paper.shape(&corners.map(|(x, y, z)| view.at(x, y, z)), color);
        }
    };
    // The wall behind, then the plate with the holes in front of it.
    block((0.0, 1.2), (0.0, 0.18), (0.0, 0.72));
    block((0.0, 1.2), (0.18, 1.0), (0.0, 0.18));
    for x in [0.32, 0.88] {
        let (cx, cy) = view.at(x, 0.6, 0.18);
        let hole = ellipse(cx, cy, unit * 0.15, unit * 0.086);
        paper.shape(&hole, Color32::from_rgb(0x1f, 0x3e, 0x57));
    }
}
