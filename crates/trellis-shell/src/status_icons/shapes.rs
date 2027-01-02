//! Icon geometry: every [`Icon`] as a short list of strokes and fills on a grid 16 units high.
//!
//! Conventions that make the set look like one family:
//! - one stroke width ([`STROKE`]) with round caps and joins, about the stem weight of the bar's
//!   regular text;
//! - straight edges on half units, so they are whole device pixels at scale 2 (and 4);
//! - shapes centred on the box's middle, which the bar lines up with the middle of the capital
//!   letters;
//! - unlit parts (volume waves, the rest of the gauge) stay visible at [`DIM`] opacity.

use trellis_proto::PowerProfile;
use vello_cpu::kurbo::{Affine, Arc, BezPath, Point, Rect, RoundedRect, Shape as _, Vec2};

use crate::night_light::NightMark;

use super::{AiIcon, AwakeIcon, BellIcon, GRID, Icon, PowerMark, VolumeLevel};

/// Stroke width of the family, in grid units.
pub const STROKE: f64 = 1.5;
/// Opacity of the unlit parts of a variable icon.
pub const DIM: f32 = 0.35;
/// Clear margin around a mark drawn over another shape.
const HALO: f64 = 1.0;
/// Curve flattening tolerance when converting shapes to paths.
const TOLERANCE: f64 = 0.01;

/// How a [`Layer`]'s path becomes coverage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pen {
    /// Fill the path (non-zero winding).
    Fill,
    /// Stroke it with this width, round caps and joins.
    Stroke(f64),
    /// Fill it and stroke its edge with this width (a grown shape with rounded corners).
    FillAndStroke(f64),
}

/// How a layer combines with the layers under it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    /// Adds ink at this opacity (`0..=1`); overlaps keep the stronger ink.
    Ink(f32),
    /// Removes the ink under it.
    Erase,
}

/// One path of an icon.
#[derive(Debug, Clone)]
pub struct Layer {
    /// The path, in grid units (y down).
    pub path: BezPath,
    /// Fill or stroke.
    pub pen: Pen,
    /// Draw or erase.
    pub op: Op,
}

impl Icon {
    /// Width of the icon's box in grid units (its height is always [`GRID`]).
    #[must_use]
    pub const fn width(self) -> f64 {
        match self {
            Self::Speaker(_) | Self::Awake(_) => 17.0,
            Self::Mic => 12.0,
            Self::Battery {
                mark: PowerMark::None,
                ..
            } => 22.0,
            Self::Battery { .. } => 31.0,
            Self::Profile(_) | Self::Ai(_) | Self::Tools | Self::Bell(_) | Self::Night(_) => GRID,
        }
    }

    /// The icon's layers, bottom first.
    #[must_use]
    pub fn layers(self) -> Vec<Layer> {
        match self {
            Self::Speaker(level) => speaker(level),
            Self::Mic => vec![
                line("M3.75 4a2.25 2.25 0 0 1 4.5 0v3a2.25 2.25 0 0 1-4.5 0z"),
                line("M1.25 7.25a4.75 4.75 0 0 0 9.5 0"),
                line("M6 12v2.25"),
            ],
            Self::Battery { pct, mark } => battery(pct, mark),
            Self::Profile(profile) => power_profile(profile),
            Self::Awake(state) => cup(state),
            Self::Night(mark) => moon(mark),
            Self::Ai(state) => ai(state),
            Self::Tools => tiles(),
            Self::Bell(state) => bell(state),
        }
    }
}

/// Parses SVG path data. The strings are constants checked by a test, so a typo there is
/// caught; at runtime it would only leave that stroke out.
fn svg(data: &str) -> BezPath {
    BezPath::from_svg(data).unwrap_or_default()
}

fn line(data: &str) -> Layer {
    stroked(svg(data), 1.0)
}

const fn stroked(path: BezPath, opacity: f32) -> Layer {
    Layer {
        path,
        pen: Pen::Stroke(STROKE),
        op: Op::Ink(opacity),
    }
}

const fn filled(path: BezPath) -> Layer {
    Layer {
        path,
        pen: Pen::Fill,
        op: Op::Ink(1.0),
    }
}

/// Clears `path` grown by [`HALO`] on every side.
const fn halo(path: BezPath) -> Layer {
    Layer {
        path,
        pen: Pen::FillAndStroke(HALO * 2.0),
        op: Op::Erase,
    }
}

fn rounded(x0: f64, y0: f64, x1: f64, y1: f64, radius: f64) -> BezPath {
    RoundedRect::from_rect(Rect::new(x0, y0, x1, y1), radius).to_path(TOLERANCE)
}

fn arc(center: Point, radius: f64, from_deg: f64, to_deg: f64) -> BezPath {
    Arc::new(
        center,
        Vec2::new(radius, radius),
        from_deg.to_radians(),
        (to_deg - from_deg).to_radians(),
        0.0,
    )
    .to_path(TOLERANCE)
}

/// Speaker cone plus three waves (lit or dimmed), or a cross when muted.
fn speaker(level: VolumeLevel) -> Vec<Layer> {
    let mut out = vec![line("M1.25 6.25h2.5l3.5-3v9.5l-3.5-3h-2.5z")];
    let lit = match level {
        VolumeLevel::Muted => {
            out.push(line("M11.25 6l4 4"));
            out.push(line("M15.25 6l-4 4"));
            return out;
        }
        VolumeLevel::Silent => 0,
        VolumeLevel::Low => 1,
        VolumeLevel::Medium => 2,
        VolumeLevel::High => 3,
    };
    for (i, radius) in [3.5, 6.0, 8.5].into_iter().enumerate() {
        let opacity = if i < lit { 1.0 } else { DIM };
        out.push(stroked(
            arc(Point::new(7.0, 8.0), radius, -40.0, 40.0),
            opacity,
        ));
    }
    out
}

/// Battery body with its terminal, filled to `pct`, with the bolt or plug standing beside it:
/// drawn over a body this small, either one hides the level.
fn battery(pct: u8, mark: PowerMark) -> Vec<Layer> {
    /// Width of a full charge bar.
    const FULL: f64 = 13.5;
    let mut out = vec![
        stroked(rounded(1.25, 3.75, 18.25, 12.25, 2.25), 1.0),
        line("M20.75 7v2"),
    ];
    if pct > 0 {
        // At least a visible sliver, so 1% does not look like an empty battery.
        let w = (FULL * f64::from(pct.min(100)) / 100.0).max(1.0);
        out.push(filled(rounded(
            3.0,
            5.5,
            3.0 + w,
            10.5,
            0.75_f64.min(w / 2.0),
        )));
    }
    match mark {
        PowerMark::None => {}
        PowerMark::Charging => out.push(filled(svg(
            "M28 2.5L23.75 8.75h2.75L25.75 13.5L30.25 7.25h-2.75z",
        ))),
        PowerMark::Plugged => out.push(filled(svg(
            "M24.5 3h1.5v2.5h2v-2.5h1.5v2.5h1v2.5a2.75 2.75 0 0 1-2.75 2.75v2.25h-1.5v-2.25a2.75 2.75 0 0 1-2.75-2.75v-2.5h1z",
        ))),
    }
    out
}

/// Leaf (saver), or a gauge lit to the middle (balanced) or all the way (performance).
fn power_profile(profile: PowerProfile) -> Vec<Layer> {
    const FROM: f64 = 155.0;
    const TO: f64 = 385.0;
    let needle_deg: f64 = match profile {
        PowerProfile::PowerSaver => {
            return vec![
                line(
                    "M13.75 2.25C13.75 9 11.5 13 7 13C4.25 13 2.25 11 2.25 8.5C2.25 4.25 7 4.25 13.75 2.25z",
                ),
                line("M1.25 14.75C2.5 11.75 5 9.5 8.25 8"),
            ];
        }
        PowerProfile::Balanced => 270.0,
        PowerProfile::Performance => 330.0,
    };
    let center = Point::new(8.0, 10.0);
    let lit_to = if profile == PowerProfile::Performance {
        TO
    } else {
        needle_deg
    };
    let tip = center + Vec2::from_angle(needle_deg.to_radians()) * 4.5;
    let mut needle = BezPath::new();
    needle.move_to(center);
    needle.line_to(tip);
    vec![
        stroked(arc(center, 7.0, FROM, TO), DIM),
        stroked(arc(center, 7.0, FROM, lit_to), 1.0),
        stroked(needle, 1.0),
    ]
}

/// A cup: cold (off), steaming (idle), steaming and full (no sleep), full under
/// a sun (the screen stays on too), with a small window (held by
/// an app), or with an exclamation mark (sleep could not be blocked).
fn cup(state: AwakeIcon) -> Vec<Layer> {
    let body = svg("M1.75 6.25h9.5v4.5a3.5 3.5 0 0 1-3.5 3.5h-2.5a3.5 3.5 0 0 1-3.5-3.5z");
    let mut out = vec![
        stroked(body.clone(), 1.0),
        line("M11.25 7.25h1.5a2.25 2.25 0 0 1 0 4.5h-1.75"),
    ];
    if state == AwakeIcon::Off {
        // Without steam the cup alone takes the middle. A whole unit keeps its edges sharp.
        for layer in &mut out {
            layer.path.apply_affine(Affine::translate((0.0, -2.0)));
        }
    }
    if matches!(state, AwakeIcon::NoSleep | AwakeIcon::ScreenOn) {
        out.push(filled(body));
    }
    match state {
        AwakeIcon::Off => {}
        AwakeIcon::App => {
            out.push(halo(rounded(9.0, 0.5, 16.0, 5.75, 1.0)));
            out.push(stroked(rounded(9.75, 1.25, 15.25, 5.0, 0.75), 1.0));
        }
        AwakeIcon::Idle | AwakeIcon::NoSleep => {
            out.push(line("M4.5 1.75v1.75"));
            out.push(line("M8.5 1.75v1.75"));
        }
        AwakeIcon::ScreenOn => {
            out.push(filled(svg("M4.75 4.5a1.75 1.75 0 0 1 3.5 0z")));
            out.push(line("M6.5 0.75v0.75"));
            out.push(line("M2.75 1.75l0.75 0.75"));
            out.push(line("M10.25 1.75l-0.75 0.75"));
        }
        AwakeIcon::Refused => {
            // Over the cup, where the steam would be, and through its rim.
            let mark = svg("M6.5 1.75v6M6.5 10.75v.01");
            out.push(Layer {
                path: mark.clone(),
                pen: Pen::Stroke(HALO.mul_add(2.0, STROKE)),
                op: Op::Erase,
            });
            out.push(stroked(mark, 1.0));
        }
    }
    out
}

/// A four-pointed star; `waist` is how far from the centre its sides are pulled in.
fn star(center: Point, radius: f64, waist: f64) -> BezPath {
    let at = |dx: f64, dy: f64| center + Vec2::new(dx, dy);
    let mut p = BezPath::new();
    p.move_to(at(0.0, -radius));
    p.quad_to(at(waist, -waist), at(radius, 0.0));
    p.quad_to(at(waist, waist), at(0.0, radius));
    p.quad_to(at(-waist, waist), at(-radius, 0.0));
    p.quad_to(at(-waist, -waist), at(0.0, -radius));
    p.close_path();
    p
}

/// The AI spark in its four states.
fn ai(state: AiIcon) -> Vec<Layer> {
    let solid = |path| Layer {
        path,
        // The thin edge rounds the tips.
        pen: Pen::FillAndStroke(0.75),
        op: Op::Ink(1.0),
    };
    match state {
        AiIcon::Ready => vec![
            solid(star(Point::new(6.75, 9.0), 5.75, 1.25)),
            solid(star(Point::new(13.0, 3.25), 2.25, 0.5)),
        ],
        AiIcon::Local => vec![
            stroked(rounded(3.25, 3.25, 12.75, 12.75, 1.75), 1.0),
            line("M6 1.25v1.5M10 1.25v1.5M6 13.25v1.5M10 13.25v1.5"),
            line("M1.25 6h1.5M1.25 10h1.5M13.25 6h1.5M13.25 10h1.5"),
            solid(star(Point::new(8.0, 8.0), 2.75, 0.75)),
        ],
        AiIcon::Offline => vec![stroked(star(Point::new(8.0, 8.0), 6.25, 1.75), 1.0)],
        AiIcon::Off => {
            let mut out = vec![solid(star(Point::new(8.0, 8.0), 6.25, 1.5))];
            out.extend(struck_through());
            out
        }
    }
}

/// The diagonal over an icon that is switched off, clear of the shape under it.
fn struck_through() -> [Layer; 2] {
    let slash = svg("M2.25 2.25l11.5 11.5");
    let gap = Layer {
        path: slash.clone(),
        pen: Pen::Stroke(HALO.mul_add(2.0, STROKE)),
        op: Op::Erase,
    };
    [gap, stroked(slash, 1.0)]
}

/// A bell with its clapper: hollow, filled (unread) or struck through (do not disturb).
fn bell(state: BellIcon) -> Vec<Layer> {
    let body = svg(
        "M2.75 11.25h10.5c-1.25-1.25-1.5-2.25-1.5-4.75a3.75 3.75 0 0 0-7.5 0c0 2.5-.25 3.5-1.5 4.75z",
    );
    let mut out = vec![stroked(body.clone(), 1.0), line("M6.75 14h2.5")];
    match state {
        BellIcon::Quiet => {}
        BellIcon::Unread => out.push(filled(body)),
        BellIcon::Off => out.extend(struck_through()),
    }
    out
}

/// A crescent: filled (the screen is warm), hollow (it will be) or struck through.
fn moon(mark: NightMark) -> Vec<Layer> {
    let body = svg("M13.5 9.5a5.75 5.75 0 1 1-7-7a4.75 4.75 0 0 0 7 7z");
    let mut out = vec![stroked(body.clone(), 1.0)];
    match mark {
        NightMark::Warm => out.push(filled(body)),
        NightMark::Waiting => {}
        NightMark::Paused => {
            out.push(filled(body));
            out.extend(struck_through());
        }
        NightMark::Off => out.extend(struck_through()),
    }
    out
}

/// Four tiles.
fn tiles() -> Vec<Layer> {
    let mut out = Vec::with_capacity(4);
    for x in [2.25, 9.75] {
        for y in [2.25, 9.75] {
            out.push(stroked(rounded(x, y, x + 4.0, y + 4.0, 0.75), 1.0));
        }
    }
    out
}
