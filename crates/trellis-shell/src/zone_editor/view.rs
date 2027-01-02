//! Where zones and buttons are, and drawing. All lengths are buffer pixels.

use egui::Color32;
use trellis_layout::Axis;
use trellis_layout::layouts::Zone;
use trellis_layout::layouts::zones::edit::Border;

use super::model::{Action, BUTTONS, Model};
use crate::canvas::Canvas;
use crate::overlay_window::Look;
use crate::text::font_px;

/// How near to a border the pointer takes hold of it, in logical pixels.
const REACH: u32 = 8;
/// How dark the windows behind become.
const SHADE: u8 = 150;
/// How much of the windows behind a zone hides.
const COVER: u8 = 225;

/// A rectangle: left, top, width, height.
type Area = (u32, u32, u32, u32);

fn contains(area: Area, (x, y): (f64, f64)) -> bool {
    let within = |at: f64, start: u32, length: u32| {
        at >= f64::from(start) && at < f64::from(start.saturating_add(length))
    };
    within(x, area.0, area.2) && within(y, area.1, area.3)
}

/// A point in percent of the window, and how near to a border counts as on it.
#[must_use]
pub fn percent(at: (f64, f64), size: (u32, u32), scale: u32) -> ((f32, f32), (f32, f32)) {
    #[expect(clippy::cast_possible_truncation, reason = "a share of a screen")]
    let share = |value: f64, side: u32| (value * 100.0 / f64::from(side.max(1))) as f32;
    let reach = f64::from(REACH.saturating_mul(scale));
    (
        (share(at.0, size.0), share(at.1, size.1)),
        (share(reach, size.0), share(reach, size.1)),
    )
}

/// The pixel of `percent` of `side`.
fn pixel(percent: f32, side: u32) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "between 0 and a side of the screen"
    )]
    let at = (f64::from(side) * f64::from(percent.clamp(0.0, 100.0)) / 100.0).round() as u32;
    at
}

fn area_of(zone: &Zone, size: (u32, u32)) -> Area {
    let (x, y) = (pixel(zone.x, size.0), pixel(zone.y, size.1));
    let (right, bottom) = (
        pixel(zone.x + zone.w, size.0),
        pixel(zone.y + zone.h, size.1),
    );
    (x, y, right.saturating_sub(x), bottom.saturating_sub(y))
}

/// The panel with the buttons at the bottom of the screen.
#[derive(Debug, Clone)]
pub struct Panel {
    area: Area,
    buttons: Vec<(Action, Area)>,
    px: f32,
    row: u32,
    pad: u32,
}

impl Panel {
    /// For a window of `size`: as many buttons beside each other as fit.
    #[must_use]
    pub fn new(size: (u32, u32), look: &Look) -> Self {
        let px = font_px(look.theme.font_size_pt(), look.scale);
        let row = look.text.metrics(px).height().saturating_mul(7) / 4;
        let pad = row / 3;
        let most = size.0.saturating_sub(pad.saturating_mul(4));
        let mut buttons = Vec::new();
        let (mut x, mut line, mut widest) = (0_u32, 0_u32, 0_u32);
        for (action, words, key) in BUTTONS {
            let width = look
                .text
                .measure(words, px)
                .saturating_add(look.text.measure(key, px))
                .saturating_add(pad.saturating_mul(3))
                .min(most);
            if x > 0 && x.saturating_add(width) > most {
                (x, line) = (0, line.saturating_add(1));
            }
            buttons.push((action, (x, line.saturating_mul(row + pad), width, row)));
            x = x.saturating_add(width).saturating_add(pad);
            widest = widest.max(x.saturating_sub(pad));
        }
        // One more row for the words above the buttons.
        let lines = line.saturating_add(2);
        let width = widest.saturating_add(pad.saturating_mul(2)).min(size.0);
        let height = lines.saturating_mul(row + pad).saturating_add(pad);
        let left = size.0.saturating_sub(width) / 2;
        let top = size.1.saturating_sub(height.saturating_add(row));
        for (_, area) in &mut buttons {
            area.0 = area.0.saturating_add(left).saturating_add(pad);
            area.1 = area
                .1
                .saturating_add(top)
                .saturating_add(row)
                .saturating_add(pad.saturating_mul(2));
        }
        Self {
            area: (left, top, width, height),
            buttons,
            px,
            row,
            pad,
        }
    }

    /// Whether the point is on the panel, and on which button.
    #[must_use]
    pub fn hit(&self, at: (f64, f64)) -> Option<Option<Action>> {
        let button = self.buttons.iter().find(|(_, area)| contains(*area, at));
        contains(self.area, at).then(|| button.map(|(action, _)| *action))
    }

    /// Draws it with `words` above the buttons; `bad` if they say what went wrong.
    fn draw(&self, canvas: &mut Canvas<'_>, look: &Look, shown: &Shown<'_>) {
        let theme = &look.theme;
        let line = look.border.saturating_mul(look.scale);
        framed(canvas, self.area, line, theme.accent, theme.background);
        let metrics = look.text.metrics(self.px);
        let (words, color) = shown
            .problem
            .map_or((shown.words, theme.foreground), |problem| {
                (problem, theme.urgent)
            });
        let room = self.area.2.saturating_sub(self.pad.saturating_mul(2));
        let left = self.area.0.saturating_add(self.pad);
        let baseline = metrics.centered_baseline(self.area.1.saturating_add(self.pad), self.row);
        let words = look.text.ellipsize(words, self.px, room);
        look.text
            .draw(canvas, left, baseline, &words, self.px, color);
        for ((action, area), (_, words, key)) in self.buttons.iter().zip(BUTTONS) {
            let under = shown.button == Some(*action);
            let edge = if under { theme.accent } else { theme.muted };
            framed(canvas, *area, look.scale, edge, theme.background);
            let baseline = metrics.centered_baseline(area.1, area.3);
            let left = area.0.saturating_add(self.pad);
            let off = *action == Action::Undo && !shown.model.can_undo();
            let color = if off { theme.muted } else { theme.foreground };
            look.text
                .draw(canvas, left, baseline, words, self.px, color);
            let right = area.0.saturating_add(area.2).saturating_sub(self.pad);
            let left = right.saturating_sub(look.text.measure(key, self.px));
            look.text
                .draw(canvas, left, baseline, key, self.px, theme.muted);
        }
    }
}

/// A filled rectangle with a border inside its edge.
fn framed(canvas: &mut Canvas<'_>, area: Area, line: u32, edge: Color32, fill: Color32) {
    let (x, y, w, h) = area;
    canvas.fill_rect(x, y, w, h, edge);
    let inner = |side: u32| side.saturating_sub(line.saturating_mul(2));
    let (left, top) = (x.saturating_add(line), y.saturating_add(line));
    canvas.fill_rect(left, top, inner(w), inner(h), fill);
}

/// What is on the screen besides the panel's place.
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a> {
    /// The zones.
    pub model: &'a Model,
    /// The button under the pointer.
    pub button: Option<Action>,
    /// The line above the buttons.
    pub words: &'a str,
    /// What went wrong, instead of it.
    pub problem: Option<&'a str>,
}

/// Draws over all of `pixels` (`Argb8888`, `size` in pixels).
pub fn draw(pixels: &mut [u8], size: (u32, u32), look: &Look, panel: &Panel, shown: &Shown<'_>) {
    let mut canvas = Canvas::new(pixels, size.0, size.1);
    canvas.fill_rect(0, 0, size.0, size.1, Color32::from_black_alpha(SHADE));
    let zones = shown.model.zones();
    // The chosen one last, in case some lie over others.
    let chosen = shown.model.chosen();
    let others = (0..zones.len()).filter(|at| *at != chosen);
    for at in others.chain([chosen]) {
        if let Some(zone) = zones.get(at) {
            let number = at.saturating_add(1);
            draw_zone(&mut canvas, look, panel.px, zone, (number, at == chosen));
        }
    }
    if let Some(border) = shown.model.border()
        && let Some(zone) = zones.get(border.zone)
    {
        draw_border(&mut canvas, look, zone, border);
    }
    panel.draw(&mut canvas, look, shown);
}

/// Half the space between two zones.
const fn gap(look: &Look) -> u32 {
    look.scale.saturating_mul(3)
}

/// A zone with its `number` and its size, and whether it is the `chosen` one.
fn draw_zone(
    canvas: &mut Canvas<'_>,
    look: &Look,
    px: f32,
    zone: &Zone,
    (number, chosen): (usize, bool),
) {
    let theme = &look.theme;
    let back = theme.background;
    let fill = Color32::from_rgba_unmultiplied(back.r(), back.g(), back.b(), COVER);
    let line = look.border.saturating_mul(look.scale);
    let (edge, line) = if chosen {
        (theme.accent, line.saturating_mul(2))
    } else {
        (theme.muted, line)
    };
    let gap = gap(look);
    let (x, y, w, h) = area_of(zone, (canvas.width(), canvas.height()));
    let inner = |side: u32| side.saturating_sub(gap.saturating_mul(2));
    let area = (
        x.saturating_add(gap),
        y.saturating_add(gap),
        inner(w),
        inner(h),
    );
    framed(canvas, area, line, edge, fill);
    let mut inside = canvas.clipped(area.0, area.1, area.2, area.3);
    let middle = area.0.saturating_add(area.2 / 2);
    let big = px * 3.0;
    let height = |px| look.text.metrics(px).height();
    let words_h = height(big).saturating_add(height(px));
    let mut top = area.1.saturating_add(area.3.saturating_sub(words_h) / 2);
    let sides = format!("{:.0} \u{d7} {:.0} %", zone.w, zone.h);
    for (words, px, color) in [
        (number.to_string(), big, edge),
        (sides, px, theme.foreground),
    ] {
        let metrics = look.text.metrics(px);
        let left = middle.saturating_sub(look.text.measure(&words, px) / 2);
        let baseline = metrics.centered_baseline(top, metrics.height());
        look.text
            .draw(&mut inside, left, baseline, &words, px, color);
        top = top.saturating_add(metrics.height());
    }
}

/// The border that the pointer can take, or has.
fn draw_border(canvas: &mut Canvas<'_>, look: &Look, zone: &Zone, border: Border) {
    let (x, y, w, h) = area_of(zone, (canvas.width(), canvas.height()));
    let gap = gap(look);
    let thick = gap.saturating_mul(2);
    let at = |start: u32, length: u32| {
        let line = if border.near {
            start
        } else {
            start.saturating_add(length)
        };
        line.saturating_sub(gap)
    };
    let color = look.theme.accent;
    match border.axis {
        Axis::Horizontal => canvas.fill_rect(at(x, w), y, thick, h, color),
        Axis::Vertical => canvas.fill_rect(x, at(y, h), w, thick, color),
    }
}
