//! From a widget's [`UiNode`] tree to positioned marks: sizes, wrapping, rows.
//!
//! [`Layout`] places everything in buffer pixels, already at the output's scale, and collects
//! the places that react to a click. Drawing the marks is a plain walk
//! ([`Scene::draw`]). Nothing here knows about Wayland or about scripts.
//!
//! Rows pack items left to right and start a new line when the next one does not fit. Within a
//! line, text-like items get the width they need and gauges, charts and columns share the
//! rest, which gives sensible results for the rows people and models write without any sizing
//! in the script.

use std::sync::Arc;

use egui::Color32;
use trellis_rhai_host::{BadgeTone, UiNode};

use super::card::MAX_CONTENT_HEIGHT;
use super::paint::{self, Point, Ring};
use crate::canvas::Canvas;
use crate::chat::clean::clean_text;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// Most lines one text wraps to.
const MAX_TEXT_LINES: usize = 12;

/// Colours, font and scale to draw with.
#[derive(Clone)]
pub struct Look {
    /// The theme's font.
    pub text: Arc<TextRenderer>,
    /// The theme's colours and font size.
    pub theme: ResolvedTheme,
    /// Buffer pixels per logical pixel.
    pub scale: u32,
}

impl Look {
    /// `logical` pixels in buffer pixels.
    #[must_use]
    pub const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    /// The body text size times `factor`.
    #[must_use]
    pub fn size(&self, factor: f32) -> f32 {
        font_px(self.theme.font_size_pt(), self.scale) * factor
    }

    /// The colour of `tone` as text or as a chart.
    #[must_use]
    pub const fn ink(&self, tone: BadgeTone) -> Color32 {
        match tone {
            BadgeTone::Neutral => self.theme.foreground,
            BadgeTone::Accent | BadgeTone::Success => self.theme.accent,
            BadgeTone::Warning => self.theme.urgent,
            BadgeTone::Danger => self.theme.privacy_indicator,
            BadgeTone::Muted => self.theme.muted,
        }
    }

    /// Like [`Self::ink`] for a gauge's filled part, where neutral means the accent.
    const fn fill(&self, tone: BadgeTone) -> Color32 {
        match tone {
            BadgeTone::Neutral => self.theme.accent,
            other => self.ink(other),
        }
    }

    /// The surface of tiles, buttons and tracks: a little of the text colour over the
    /// background, so it is visible in light and dark themes alike.
    #[must_use]
    pub fn raised(&self) -> Color32 {
        mix(self.theme.background, self.theme.foreground, 26)
    }
}

/// `over` at `share`/255 on opaque `under`.
#[must_use]
pub fn mix(under: Color32, over: Color32, share: u8) -> Color32 {
    let channel = |a: u8, b: u8| {
        let (a, b, share) = (u16::from(a), u16::from(b), u16::from(share));
        u8::try_from((a * (255 - share) + b * share) / 255).unwrap_or(u8::MAX)
    };
    Color32::from_rgb(
        channel(under.r(), over.r()),
        channel(under.g(), over.g()),
        channel(under.b(), over.b()),
    )
}

/// A rectangle in buffer pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Area {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Area {
    /// Whether the buffer position `(x, y)` is inside.
    #[must_use]
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= f64::from(self.x)
            && y >= f64::from(self.y)
            && x < f64::from(self.x.saturating_add(self.w))
            && y < f64::from(self.y.saturating_add(self.h))
    }
}

impl Area {
    /// From `(x0, y0)` to `(x1, y1)`, widened to whole pixels.
    fn spanning((x0, y0): Point, (x1, y1): Point) -> Self {
        // Saturates; NaN casts to 0.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = |v: f64| v as u32;
        let (x, y) = (whole(x0.floor()), whole(y0.floor()));
        Self {
            x,
            y,
            w: whole(x1.ceil()).saturating_sub(x),
            h: whole(y1.ceil()).saturating_sub(y),
        }
    }

    const fn right(&self) -> u32 {
        self.x.saturating_add(self.w)
    }

    const fn bottom(&self) -> u32 {
        self.y.saturating_add(self.h)
    }

    const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Whether they have a pixel in common.
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        !self.common(other).is_empty()
    }

    fn common(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Self {
            x,
            y,
            w: self.right().min(other.right()).saturating_sub(x),
            h: self.bottom().min(other.bottom()).saturating_sub(y),
        }
    }

    /// The smallest one that holds both.
    pub(super) fn around(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            w: self.right().max(other.right()).saturating_sub(x),
            h: self.bottom().max(other.bottom()).saturating_sub(y),
        }
    }
}

/// Something on a widget that reacts to a click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// One of the script's buttons.
    Button {
        /// The function to call.
        action: String,
        /// Its argument.
        arg: Option<serde_json::Value>,
    },
    /// One of the script's checkboxes.
    Checkbox {
        /// Its storage key.
        key: String,
        /// Whether it is ticked now.
        checked: bool,
    },
    /// Opens or closes the widget's menu.
    Menu,
    /// Keep the widget.
    Keep,
    /// Keep it, and take it off the screen.
    ToolsOnly,
    /// Go back to what it was before the AI changed it.
    UndoAi,
    /// Float it above windows, or put it back.
    Float(bool),
    /// Take it off the screen.
    Close,
}

/// One thing to draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Mark {
    Text {
        x: u32,
        baseline: u32,
        /// How wide it is at most. It is cut off a letter's width past that.
        width: u32,
        text: String,
        size: f32,
        color: Color32,
    },
    Rounded {
        area: Area,
        radius: u32,
        color: Color32,
    },
    Ring {
        ring: Ring,
        track: Color32,
        fill: Color32,
    },
    Line {
        points: Vec<Point>,
        width: f64,
        color: Color32,
    },
    Chart {
        points: Vec<Point>,
        floor: f64,
        color: Color32,
    },
}

impl Mark {
    /// Where it ends, for cutting off contents that are too tall.
    pub(super) fn bottom(&self) -> u32 {
        let whole = |v: f64| {
            // Saturates; NaN casts to 0.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let whole = v.ceil() as u32;
            whole
        };
        match self {
            Self::Text { baseline, .. } => *baseline,
            Self::Rounded { area, .. } => area.y.saturating_add(area.h),
            Self::Ring { ring, .. } => whole(ring.center.1 + ring.radius),
            Self::Line { points, .. } => whole(points.iter().map(|p| p.1).fold(0.0, f64::max)),
            Self::Chart { floor, .. } => whole(*floor),
        }
    }

    /// The pixels it may touch. Drawing is cut off there, so that this is always true.
    fn bounds(&self) -> Area {
        let around = |points: &[Point], by: f64| {
            let (mut from, mut to) = ((f64::MAX, f64::MAX), (0.0_f64, 0.0_f64));
            for p in points {
                from = (from.0.min(p.0 - by), from.1.min(p.1 - by));
                to = (to.0.max(p.0 + by), to.1.max(p.1 + by));
            }
            Area::spanning(from, to)
        };
        match self {
            Self::Text {
                x,
                baseline,
                width,
                size,
                ..
            } => {
                let letter = crate::text::ceil_px(*size);
                let (left, top) = (
                    x.saturating_sub(letter),
                    baseline.saturating_sub(letter.saturating_mul(2)),
                );
                let right = x.saturating_add(*width).saturating_add(letter);
                Area {
                    x: left,
                    y: top,
                    w: right - left,
                    h: baseline.saturating_add(letter) - top,
                }
            }
            Self::Rounded { area, .. } => *area,
            Self::Ring { ring, .. } => around(&[ring.center], ring.radius + 1.0),
            Self::Line { points, width, .. } => around(points, width / 2.0 + 1.0),
            Self::Chart { points, floor, .. } => {
                let line = around(points, 1.0);
                line.around(&Area::spanning((f64::from(line.x), *floor), (0.0, *floor)))
            }
        }
    }

    /// Moves it by whole pixels.
    fn shift(&mut self, dx: u32, dy: u32) {
        let (fx, fy) = (f64::from(dx), f64::from(dy));
        match self {
            Self::Text { x, baseline, .. } => {
                *x = x.saturating_add(dx);
                *baseline = baseline.saturating_add(dy);
            }
            Self::Rounded { area, .. } => {
                area.x = area.x.saturating_add(dx);
                area.y = area.y.saturating_add(dy);
            }
            Self::Ring { ring, .. } => {
                ring.center = (ring.center.0 + fx, ring.center.1 + fy);
            }
            Self::Line { points, .. } => shift_points(points, fx, fy),
            Self::Chart { points, floor, .. } => {
                shift_points(points, fx, fy);
                *floor += fy;
            }
        }
    }
}

fn shift_points(points: &mut [Point], dx: f64, dy: f64) {
    for p in points {
        *p = (p.0 + dx, p.1 + dy);
    }
}

/// Marks and clickable areas, positioned from their own top-left corner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    /// Size in buffer pixels.
    pub size: (u32, u32),
    pub(crate) marks: Vec<Mark>,
    /// Clickable areas.
    pub hits: Vec<(Area, Control)>,
}

impl Scene {
    /// Adds `other` with its corner at `(dx, dy)`. The size is left alone.
    pub(crate) fn place(&mut self, other: Self, dx: u32, dy: u32) {
        self.marks.extend(other.marks.into_iter().map(|mut mark| {
            mark.shift(dx, dy);
            mark
        }));
        self.hits
            .extend(other.hits.into_iter().map(|(mut area, control)| {
                area.x = area.x.saturating_add(dx);
                area.y = area.y.saturating_add(dy);
                (area, control)
            }));
    }

    /// All of it.
    pub(super) const fn whole(&self) -> Area {
        Area {
            x: 0,
            y: 0,
            w: self.size.0,
            h: self.size.1,
        }
    }

    /// Where it looks different from `before`, a scene of the same size.
    pub(super) fn changes(&self, before: &Self) -> Vec<Area> {
        let (new, old) = (&self.marks, &before.marks);
        let same = new.iter().zip(old).take_while(|(a, b)| a == b).count();
        let (new, old) = (new.get(same..), old.get(same..));
        let (new, old) = (new.unwrap_or_default(), old.unwrap_or_default());
        let (ends_new, ends_old) = (new.iter().rev(), old.iter().rev());
        let same = ends_new.zip(ends_old).take_while(|(a, b)| a == b).count();
        let new = new.get(..new.len() - same).unwrap_or_default();
        let old = old.get(..old.len() - same).unwrap_or_default();
        // Marks that only changed in place keep their order, so equal ones among them count
        // for nothing. Otherwise everything between the equal ends does.
        let in_place = new.len() == old.len();
        let differs = |at: usize| !in_place || new.get(at) != old.get(at);
        [new, old]
            .into_iter()
            .flat_map(|marks| marks.iter().enumerate())
            .filter(|(at, _)| differs(*at))
            .map(|(_, mark)| mark.bounds().common(&self.whole()))
            .filter(|area| !area.is_empty())
            .collect()
    }

    /// Paints what is inside `place` anew, over whatever `pixels` held there.
    pub(super) fn paint_in(&self, place: Area, look: &Look, pixels: &mut [u8]) {
        let mut canvas = Canvas::new(pixels, self.size.0, self.size.1);
        let mut canvas = canvas.clipped(place.x, place.y, place.w, place.h);
        canvas.fill_rect(0, 0, self.size.0, self.size.1, Color32::TRANSPARENT);
        self.draw(&mut canvas, look);
    }

    /// Draws every mark that reaches into the canvas's clip.
    pub fn draw(&self, canvas: &mut Canvas<'_>, look: &Look) {
        for mark in &self.marks {
            let Area { x, y, w, h } = mark.bounds();
            let canvas = &mut canvas.clipped(x, y, w, h);
            if canvas.clip().is_empty() {
                continue;
            }
            match mark {
                Mark::Text {
                    x,
                    baseline,
                    text,
                    size,
                    color,
                    ..
                } => {
                    look.text.draw(canvas, *x, *baseline, text, *size, *color);
                }
                Mark::Rounded {
                    area,
                    radius,
                    color,
                } => {
                    // Radii are a few pixels; the cast is exact.
                    #[allow(clippy::cast_precision_loss)]
                    let radius = *radius as f32;
                    canvas.fill_rounded_rect(area.x, area.y, area.w, area.h, radius, *color);
                }
                Mark::Ring { ring, track, fill } => ring.draw(canvas, *track, *fill),
                Mark::Line {
                    points,
                    width,
                    color,
                } => paint::polyline(canvas, points, *width, *color),
                Mark::Chart {
                    points,
                    floor,
                    color,
                } => paint::area(canvas, points, *floor, color.gamma_multiply(0.18)),
            }
        }
    }

    /// The control at the buffer position `at`.
    #[must_use]
    pub fn control_at(&self, at: (f64, f64)) -> Option<&Control> {
        self.hits
            .iter()
            .rev()
            .find(|(area, _)| area.contains(at))
            .map(|(_, control)| control)
    }
}

/// Places a tree for a given look.
pub struct Layout<'l> {
    look: &'l Look,
    /// The control under the pointer, drawn highlighted.
    hot: Option<&'l Control>,
}

impl<'l> Layout<'l> {
    /// A layout for `look`, highlighting `hot`.
    #[must_use]
    pub const fn new(look: &'l Look, hot: Option<&'l Control>) -> Self {
        Self { look, hot }
    }

    /// `node` laid out in `width` buffer pixels.
    #[must_use]
    pub fn node(&self, node: &UiNode, width: u32) -> Scene {
        let look = self.look;
        match node {
            UiNode::Column { children } => self.column(children, width),
            UiNode::Row { children } => self.row(children, width),
            UiNode::Heading { text } => {
                self.text(text, look.size(1.1), look.theme.foreground, width)
            }
            UiNode::Label { text, tone } => self.text(text, look.size(1.0), look.ink(*tone), width),
            UiNode::Big { text, tone } => {
                let size = self.fitting(text, look.size(2.6), width);
                self.text(text, size, look.ink(*tone), width)
            }
            UiNode::Metric { label, value, unit } => self.metric(label, value, unit, width),
            UiNode::ProgressBar {
                label,
                fraction,
                tone,
            } => self.progress(label, *fraction, look.fill(*tone), width),
            UiNode::Ring {
                fraction,
                text,
                label,
                tone,
            } => self.ring(*fraction, text, label, look.fill(*tone), width),
            UiNode::Sparkline { label, values } => self.sparkline(label, values, width),
            UiNode::Badge { label, tone } => self.badge(label, *tone, width),
            UiNode::Button { label, action, arg } => {
                let control = Control::Button {
                    action: action.clone(),
                    arg: arg.clone(),
                };
                self.button(label, control, width)
            }
            UiNode::Checkbox {
                label,
                key,
                checked,
            } => self.checkbox(label, key, *checked, width),
            UiNode::Separator => {
                let mut scene = Scene {
                    size: (width, look.px(1)),
                    ..Scene::default()
                };
                scene.marks.push(Mark::Rounded {
                    area: Area {
                        w: width,
                        h: look.px(1),
                        ..Area::default()
                    },
                    radius: 0,
                    color: look.raised(),
                });
                scene
            }
        }
    }

    /// The height past which nothing is laid out any more, because a card does not show it.
    const fn enough(&self) -> u32 {
        self.look.px(MAX_CONTENT_HEIGHT)
    }

    fn column(&self, children: &[UiNode], width: u32) -> Scene {
        let gap = self.look.px(8);
        let mut out = Scene::default();
        let mut y = 0;
        for child in children {
            if y > self.enough() {
                break;
            }
            let scene = self.node(child, width);
            let height = scene.size.1;
            if y > 0 {
                y += gap;
            }
            out.place(scene, 0, y);
            y += height;
        }
        out.size = (width, y);
        out
    }

    /// The width `node` needs in a row, and whether it takes any more it can get.
    fn wants(&self, node: &UiNode) -> (u32, bool) {
        let look = self.look;
        let text = |text: &str, size: f32| self.measure(text, size);
        match node {
            UiNode::Heading { text: t } => (text(t, look.size(1.1)), false),
            UiNode::Label { text: t, .. } => (text(t, look.size(1.0)), false),
            UiNode::Big { text: t, .. } => (text(t, look.size(2.6)), false),
            UiNode::Badge { label, .. } => (text(label, look.size(0.82)) + look.px(16), false),
            UiNode::Button { label, .. } => (text(label, look.size(0.95)) + look.px(24), false),
            UiNode::Checkbox { label, .. } => (text(label, look.size(1.0)) + look.px(26), false),
            UiNode::Metric { label, value, unit } => {
                let value = text(value, look.size(1.35)) + self.unit_width(unit);
                (text(label, look.size(0.82)).max(value) + look.px(20), true)
            }
            UiNode::Ring { .. } => (look.px(64), true),
            UiNode::ProgressBar { .. } | UiNode::Sparkline { .. } | UiNode::Separator => {
                (look.px(72), true)
            }
            UiNode::Column { children } => {
                let widest = children.iter().map(|c| self.wants(c).0).max();
                (widest.unwrap_or(0), true)
            }
            UiNode::Row { children } => {
                let gaps = u32::try_from(children.len().saturating_sub(1)).unwrap_or(0);
                let sum: u32 = children.iter().map(|c| self.wants(c).0).sum();
                (sum + gaps * look.px(8), true)
            }
        }
    }

    fn row(&self, children: &[UiNode], width: u32) -> Scene {
        let gap = self.look.px(8);
        let mut lines: Vec<Vec<(&UiNode, u32, bool)>> = Vec::new();
        let mut used = 0_u32;
        for child in children {
            let (wants, stretches) = self.wants(child);
            let wants = wants.min(width);
            let item = (child, wants, stretches);
            match lines.last_mut() {
                Some(line) if used + gap + wants <= width => {
                    line.push(item);
                    used += gap + wants;
                }
                _ => {
                    lines.push(vec![item]);
                    used = wants;
                }
            }
        }
        let mut out = Scene::default();
        let mut y = 0;
        for line in lines {
            if y > self.enough() {
                break;
            }
            let scene = self.row_line(&line, width, gap);
            let height = scene.size.1;
            if y > 0 {
                y += gap;
            }
            out.place(scene, 0, y);
            y += height;
        }
        out.size = (width, y);
        out
    }

    /// One line of a row: the spare width goes to the items that stretch, making them as equal
    /// as their needs allow.
    fn row_line(&self, line: &[(&UiNode, u32, bool)], width: u32, gap: u32) -> Scene {
        let gaps = gap * u32::try_from(line.len().saturating_sub(1)).unwrap_or(0);
        let fixed: u32 = line.iter().filter(|i| !i.2).map(|i| i.1).sum();
        let stretching = u32::try_from(line.iter().filter(|i| i.2).count()).unwrap_or(0);
        let room = width.saturating_sub(gaps + fixed);
        let share = room.checked_div(stretching).unwrap_or(0);
        // Items needing more than an equal share keep their need; the others split the rest.
        let (mut big, mut small) = (0_u32, 0_u32);
        for (_, wants, _) in line.iter().filter(|i| i.2) {
            if *wants > share {
                big += wants;
            } else {
                small += 1;
            }
        }
        let rest = room.saturating_sub(big).checked_div(small).unwrap_or(0);
        let scenes: Vec<(u32, Scene)> = line
            .iter()
            .map(|(node, wants, stretches)| {
                let w = if *stretches && *wants <= share {
                    rest
                } else {
                    *wants
                };
                (w, self.node(node, w))
            })
            .collect();
        let height = scenes.iter().map(|(_, s)| s.size.1).max().unwrap_or(0);
        let mut out = Scene::default();
        let mut x = 0;
        for (w, scene) in scenes {
            let y = height.saturating_sub(scene.size.1) / 2;
            out.place(scene, x, y);
            x += w + gap;
        }
        out.size = (width, height);
        out
    }

    fn measure(&self, text: &str, size: f32) -> u32 {
        self.look.text.measure(&clean_text(text), size)
    }

    /// `size`, reduced until `text` fits `width` on one line (down to a third).
    fn fitting(&self, text: &str, size: f32, width: u32) -> f32 {
        let natural = self.measure(text, size);
        if natural <= width || natural == 0 {
            return size;
        }
        // Widths are far below 2^24, so the casts are exact.
        #[allow(clippy::cast_precision_loss)]
        let ratio = width as f32 / natural as f32;
        size * (ratio * 0.99).max(0.34)
    }

    /// Wrapped text.
    pub(super) fn text(&self, text: &str, size: f32, color: Color32, width: u32) -> Scene {
        let metrics = self.look.text.metrics(size);
        let lines = self.wrap(&clean_text(text), size, width);
        let mut scene = Scene::default();
        let mut y = 0;
        for line in lines {
            scene.marks.push(Mark::Text {
                x: 0,
                baseline: y + metrics.ascent,
                width,
                text: line,
                size,
                color,
            });
            y += metrics.height();
        }
        scene.size = (width, y);
        scene
    }

    /// `text` in lines no wider than `width`, broken at spaces, and inside a word only when it
    /// is longer than a whole line. The last line allowed ends in an ellipsis if more follows.
    fn wrap(&self, text: &str, size: f32, width: u32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            if lines.len() > MAX_TEXT_LINES {
                break;
            }
            let words: Vec<&str> = paragraph.split_whitespace().collect();
            self.wrap_paragraph(&words.join(" "), size, width, &mut lines);
        }
        if lines.len() > MAX_TEXT_LINES {
            lines.truncate(MAX_TEXT_LINES);
            if let Some(last) = lines.last_mut() {
                *last = self
                    .look
                    .text
                    .ellipsize(&format!("{last} \u{2026}"), size, width);
            }
        }
        lines
    }

    /// Adds the lines of `text`, whose words are separated by single spaces, until there are
    /// more than [`MAX_TEXT_LINES`]. Shapes it once: measuring every possible line instead
    /// takes seconds for a widget full of long words.
    fn wrap_paragraph(&self, text: &str, size: f32, width: u32, lines: &mut Vec<String>) {
        // Widths are far below 2^24, so the cast is exact.
        #[allow(clippy::cast_precision_loss)]
        let room = width as f32;
        let mut push = |from: usize, to: usize| {
            lines.push(text.get(from..to).unwrap_or_default().to_owned());
            lines.len() > MAX_TEXT_LINES
        };
        // Where the line starts, in bytes and pixels, and the same for the text looked at.
        let (mut start, mut start_x) = (0, 0.0);
        let (mut at, mut at_x) = (0, 0.0);
        // The last space in the line: where it is, and where the next line would start.
        let mut space: Option<(usize, usize, f32)> = None;
        for (end, x) in self.look.text.advances(text, size) {
            if text.get(at..end) == Some(" ") {
                space = Some((at, end, x));
            } else {
                if x - start_x > room
                    && let Some((cut, next, next_x)) = space.take()
                {
                    if push(start, cut) {
                        return;
                    }
                    (start, start_x) = (next, next_x);
                }
                if x - start_x > room && at > start {
                    if push(start, at) {
                        return;
                    }
                    (start, start_x) = (at, at_x);
                }
            }
            (at, at_x) = (end, x);
        }
        let _ = push(start, text.len());
    }

    /// One line, cut with an ellipsis if needed, placed by `align` (0 left, 1 centre, 2 right).
    pub(super) fn line(
        &self,
        text: &str,
        size: f32,
        color: Color32,
        area: Area,
        align: u32,
    ) -> Mark {
        let one_line = clean_text(text).replace('\n', " ");
        let text = self.look.text.ellipsize(&one_line, size, area.w);
        let width = self.look.text.measure(&text, size);
        let spare = area.w.saturating_sub(width);
        Mark::Text {
            x: area.x + spare * align / 2,
            baseline: self
                .look
                .text
                .metrics(size)
                .centered_baseline(area.y, area.h),
            width,
            text,
            size,
            color,
        }
    }

    fn unit_width(&self, unit: &str) -> u32 {
        if unit.is_empty() {
            0
        } else {
            self.measure(unit, self.look.size(0.82)) + self.look.px(3)
        }
    }

    fn metric(&self, label: &str, value: &str, unit: &str, width: u32) -> Scene {
        let look = self.look;
        let (pad, small) = (look.px(10), look.size(0.82));
        let inner = width.saturating_sub(pad * 2);
        let label_h = look.text.metrics(small).height();
        let unit_w = self.unit_width(unit).min(inner);
        let value_size = self.fitting(value, look.size(1.35), inner.saturating_sub(unit_w));
        let value_h = look.text.metrics(look.size(1.35)).height();
        let top = look.px(8);
        let mut scene = Scene {
            size: (width, top * 2 + label_h + value_h),
            ..Scene::default()
        };
        scene.marks.push(Mark::Rounded {
            area: Area {
                w: width,
                h: scene.size.1,
                ..Area::default()
            },
            radius: look.px(8),
            color: look.raised(),
        });
        let row = |y, h, x, w| Area { x, y, w, h };
        scene.marks.push(self.line(
            label,
            small,
            look.theme.muted,
            row(top, label_h, pad, inner),
            0,
        ));
        let value_area = row(top + label_h, value_h, pad, inner.saturating_sub(unit_w));
        let mark = self.line(value, value_size, look.theme.foreground, value_area, 0);
        // The unit sits on the value's baseline, right after it.
        if let Mark::Text { text, baseline, .. } = &mark
            && !unit.is_empty()
        {
            let after = look.text.measure(text, value_size) + look.px(3);
            let mut unit = self.line(
                unit,
                small,
                look.theme.muted,
                row(0, 1, pad + after, unit_w),
                0,
            );
            if let Mark::Text { baseline: b, .. } = &mut unit {
                *b = *baseline;
            }
            scene.marks.push(unit);
        }
        scene.marks.push(mark);
        scene
    }

    /// A small caption line with something on its right, or nothing if both are empty.
    fn caption(&self, left: &str, right: &str, width: u32) -> Scene {
        if left.is_empty() && right.is_empty() {
            return Scene::default();
        }
        let (small, muted) = (self.look.size(0.82), self.look.theme.muted);
        let height = self.look.text.metrics(small).height();
        let right_w = self.measure(right, small).min(width);
        let area = |x, w| Area {
            x,
            y: 0,
            w,
            h: height,
        };
        let left_w = width.saturating_sub(right_w + self.look.px(6));
        Scene {
            size: (width, height + self.look.px(4)),
            marks: vec![
                self.line(left, small, muted, area(0, left_w), 0),
                self.line(right, small, muted, area(width - right_w, right_w), 2),
            ],
            hits: Vec::new(),
        }
    }

    fn progress(&self, label: &str, fraction: f64, fill: Color32, width: u32) -> Scene {
        let percent = if label.is_empty() {
            String::new()
        } else {
            format!("{:.0}%", fraction * 100.0)
        };
        let mut scene = self.caption(label, &percent, width);
        let (y, h) = (scene.size.1, self.look.px(6));
        let bar = |w, color| Mark::Rounded {
            area: Area { x: 0, y, w, h },
            radius: h / 2,
            color,
        };
        scene.marks.push(bar(width, self.look.raised()));
        // In 0..=width by the clamp.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let filled = (fraction.clamp(0.0, 1.0) * f64::from(width)).round() as u32;
        if filled > 0 {
            // Never narrower than its own round ends.
            scene.marks.push(bar(filled.max(h).min(width), fill));
        }
        scene.size = (width, y + h);
        scene
    }

    fn ring(&self, fraction: f64, text: &str, label: &str, fill: Color32, width: u32) -> Scene {
        let look = self.look;
        let diameter = width.min(look.px(84));
        let left = (width - diameter) / 2;
        let thickness = f64::from(look.px(7));
        let radius = f64::from(diameter) / 2.0;
        let mut scene = Scene::default();
        scene.marks.push(Mark::Ring {
            ring: Ring {
                center: (f64::from(left) + radius, radius),
                radius,
                thickness,
                fraction,
            },
            track: look.raised(),
            fill,
        });
        let inner = diameter.saturating_sub(look.px(7) * 2 + look.px(10));
        let size = self.fitting(text, look.size(1.3), inner);
        let middle = Area {
            x: left + (diameter - inner) / 2,
            y: 0,
            w: inner,
            h: diameter,
        };
        scene
            .marks
            .push(self.line(text, size, look.theme.foreground, middle, 1));
        let height = if label.is_empty() {
            diameter
        } else {
            let small = look.size(0.82);
            let area = Area {
                x: 0,
                y: diameter + look.px(4),
                w: width,
                h: look.text.metrics(small).height(),
            };
            scene
                .marks
                .push(self.line(label, small, look.theme.muted, area, 1));
            area.y + area.h
        };
        scene.size = (width, height);
        scene
    }

    fn sparkline(&self, label: &str, values: &[f64], width: u32) -> Scene {
        let look = self.look;
        let mut scene = self.caption(label, "", width);
        let (top, height) = (scene.size.1, look.px(40));
        scene.size = (width, top + height);
        let (inset, dot) = (f64::from(look.px(3)), f64::from(look.px(5)));
        let floor = f64::from(top + height);
        if values.len() < 2 {
            let area = Area {
                x: 0,
                y: top,
                w: width,
                h: height,
            };
            scene.marks.push(self.line(
                "collecting\u{2026}",
                look.size(0.82),
                look.theme.muted,
                area,
                1,
            ));
            return scene;
        }
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        // A nearly flat series stays nearly flat instead of filling the height with noise.
        let min_span = (high.abs().max(low.abs()) * 0.1).max(1e-9);
        let slack = (min_span - (high - low)).max(0.0);
        let (low, span) = (low - slack / 2.0, (high - low).max(min_span));
        let last = u32::try_from(values.len() - 1).unwrap_or(1);
        let points: Vec<Point> = (0_u32..)
            .zip(values)
            .map(|(i, value)| {
                let x = f64::from(i) / f64::from(last);
                let up = (value - low) / span;
                (
                    x.mul_add(2.0_f64.mul_add(-inset, f64::from(width)), inset),
                    up.mul_add(-2.0_f64.mul_add(-inset, f64::from(height)), floor - inset),
                )
            })
            .collect();
        let accent = look.theme.accent;
        let end = points.last().copied().unwrap_or_default();
        scene.marks.push(Mark::Chart {
            points: points.clone(),
            floor,
            color: accent,
        });
        let line = |points, width| Mark::Line {
            points,
            width,
            color: accent,
        };
        scene.marks.push(line(points, f64::from(look.scale) * 1.6));
        scene.marks.push(line(vec![end, end], dot));
        scene
    }

    fn badge(&self, label: &str, tone: BadgeTone, width: u32) -> Scene {
        let look = self.look;
        let small = look.size(0.82);
        let w = (self.measure(label, small) + look.px(16)).min(width);
        let h = look.text.metrics(small).height() + look.px(6);
        let (fill, ink) = match tone {
            BadgeTone::Neutral | BadgeTone::Muted => (look.raised(), look.ink(tone)),
            _ => (look.ink(tone), look.theme.background),
        };
        let mut scene = Scene {
            size: (w, h),
            ..Scene::default()
        };
        let area = Area { x: 0, y: 0, w, h };
        scene.marks.push(Mark::Rounded {
            area,
            radius: h / 2,
            color: fill,
        });
        let inner = Area {
            x: look.px(8),
            w: w.saturating_sub(look.px(16)),
            ..area
        };
        scene.marks.push(self.line(label, small, ink, inner, 1));
        scene
    }

    /// A button as wide as its label needs.
    fn button(&self, label: &str, control: Control, width: u32) -> Scene {
        let look = self.look;
        let size = look.size(0.95);
        let w = (self.measure(label, size) + look.px(24)).min(width);
        let h = look.text.metrics(size).height() + look.px(12);
        let hot = self.hot == Some(&control);
        let area = Area { x: 0, y: 0, w, h };
        let color = if hot {
            look.theme.accent
        } else {
            look.raised()
        };
        let ink = if hot {
            look.theme.background
        } else {
            look.theme.foreground
        };
        let inner = Area {
            x: look.px(12),
            w: w.saturating_sub(look.px(24)),
            ..area
        };
        Scene {
            size: (w, h),
            marks: vec![
                Mark::Rounded {
                    area,
                    radius: look.px(8),
                    color,
                },
                self.line(label, size, ink, inner, 1),
            ],
            hits: vec![(area, control)],
        }
    }

    fn checkbox(&self, label: &str, key: &str, checked: bool, width: u32) -> Scene {
        let look = self.look;
        let control = Control::Checkbox {
            key: key.to_owned(),
            checked,
        };
        let hot = self.hot == Some(&control);
        let (side, indent) = (look.px(16), look.px(26));
        let color = if checked {
            look.theme.muted
        } else {
            look.theme.foreground
        };
        let text = self.text(label, look.size(1.0), color, width.saturating_sub(indent));
        let line_h = look.text.metrics(look.size(1.0)).height();
        let height = text.size.1.max(side);
        let top = line_h.saturating_sub(side) / 2;
        let edge = if checked || hot {
            look.theme.accent
        } else {
            look.theme.muted
        };
        let mut scene = Scene {
            size: (width, height),
            ..Scene::default()
        };
        let outer = Area {
            x: 0,
            y: top,
            w: side,
            h: side,
        };
        let rounded = |area, color| Mark::Rounded {
            area,
            radius: look.px(4),
            color,
        };
        scene.marks.push(rounded(outer, edge));
        if checked {
            let at = |x: f64, y: f64| {
                let side = f64::from(side);
                (x * side, y.mul_add(side, f64::from(top)))
            };
            scene.marks.push(Mark::Line {
                points: vec![at(0.24, 0.53), at(0.43, 0.71), at(0.77, 0.32)],
                width: f64::from(look.scale) * 2.0,
                color: look.theme.background,
            });
        } else {
            let line = look.px(1) + look.scale / 2;
            let inner = Area {
                x: line,
                y: top + line,
                w: side.saturating_sub(line * 2),
                h: side.saturating_sub(line * 2),
            };
            scene.marks.push(rounded(inner, look.theme.background));
        }
        scene.place(text, indent, 0);
        let area = Area {
            w: width,
            h: height,
            ..Area::default()
        };
        scene.hits.push((area, control));
        scene
    }
}
