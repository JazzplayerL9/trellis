//! The bar's right-hand widgets in the icon styles (`[bar] style = "icons"` and
//! `"icons_and_text"`): layout, hover highlight, drawing and hit spans.
//!
//! Icons, states and colours come from [`crate::status_icons`]; this module only places them.
//! Neighbouring widgets' hit spans meet halfway between them, so there are no dead gaps to aim
//! around even though the icons are narrower than the words were.

use egui::Color32;
use trellis_proto::StateSnapshot;
use trellis_proto::config::{BarModule, BarStyle};

use super::{
    BarFrame, BarHitRegions, BarPainter, SEGMENT_GAP, format_ai_pill, format_audio_pill,
    format_power_pill, paint_alerts,
};
use crate::ResolvedTheme;
use crate::notify::Badge;
use crate::status_icons::raster::{draw_icon, icon_width};
use crate::status_icons::state::{Part, ai_parts, audio_parts, bell_parts, power_parts};
use crate::status_icons::{Icon, state};
use crate::stay_awake;

/// Gap between an icon and the text it belongs to (logical px).
const ICON_TEXT_GAP: u32 = 5;
/// Gap between two unrelated parts of one widget (logical px).
const PART_GAP: u32 = 8;
/// How far the hover highlight reaches past a widget (logical px).
const HOVER_PAD: u32 = 6;
/// Icon height over the font's pixel size: 16 px for the default 11 pt.
const ICON_PER_FONT_PX: f32 = 1.09;
/// Smallest space above and below an icon (logical px).
const ICON_INSET_Y: u32 = 2;

/// A `[start, end)` span in buffer pixels.
type Span = (u32, u32);

/// Icon height in device pixels: a whole number of logical pixels near the font size, so the
/// shapes' straight edges stay on whole pixels, and never taller than the bar.
pub(super) fn icon_px(font_px: f32, bar_h: u32, scale: u32) -> u32 {
    let scale = scale.max(1);
    #[allow(clippy::cast_precision_loss)]
    let logical = (font_px * ICON_PER_FONT_PX / scale as f32).round();
    // `font_px` clamps its result to 1..=512.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let wanted = (logical.max(1.0) as u32).saturating_mul(scale);
    wanted.min(bar_h.saturating_sub(ICON_INSET_Y.saturating_mul(scale) * 2))
}

/// Places widgets from right to left.
struct Placer<'p, 'c, 'a> {
    p: &'p mut BarPainter<'c, 'a>,
    /// Right edge of the next widget.
    right: u32,
    icon_h: u32,
    /// Pointer position in buffer pixels, while it is over the bar.
    hover: Option<u32>,
}

impl Placer<'_, '_, '_> {
    fn part_width(&self, part: &Part) -> u32 {
        match part {
            Part::Icon(icon, _) => icon_width(*icon, self.icon_h),
            Part::Text(text, _) => self.p.measure(text),
        }
    }

    /// Gap between two neighbouring parts.
    const fn gap(&self, before: &Part, after: &Part) -> u32 {
        self.p.px(match (before, after) {
            (Part::Icon(..), Part::Text(..)) => ICON_TEXT_GAP,
            _ => PART_GAP,
        })
    }

    /// Draws one widget ending at `self.right` and moves on to the next; returns its hit span.
    fn place(&mut self, parts: &[Part], clickable: bool) -> Span {
        let gaps: u32 = parts
            .iter()
            .zip(parts.iter().skip(1))
            .map(|(a, b)| self.gap(a, b))
            .sum();
        let width: u32 = parts.iter().map(|part| self.part_width(part)).sum();
        let x0 = self.right.saturating_sub(width.saturating_add(gaps));
        let half_gap = self.p.px(SEGMENT_GAP) / 2;
        let span = (
            x0.saturating_sub(half_gap),
            self.right.saturating_add(half_gap),
        );
        if clickable && self.hover.is_some_and(|x| x >= span.0 && x < span.1) {
            let pad = self.p.px(HOVER_PAD);
            let surface = self.p.theme.panel_surface();
            self.p.pill(
                x0.saturating_sub(pad),
                self.right.saturating_sub(x0).saturating_add(pad * 2),
                surface,
            );
        }
        let top = self.p.canvas.height().saturating_sub(self.icon_h) / 2;
        let mut x = x0;
        for (i, part) in parts.iter().enumerate() {
            match part {
                Part::Icon(icon, color) => {
                    draw_icon(self.p.canvas, *icon, x, top, self.icon_h, *color);
                }
                Part::Text(text, color) => {
                    self.p.label(x, text, *color);
                }
            }
            x = x.saturating_add(self.part_width(part));
            if let Some(next) = parts.get(i.saturating_add(1)) {
                x = x.saturating_add(self.gap(part, next));
            }
        }
        self.right = x0.saturating_sub(self.p.px(SEGMENT_GAP));
        span
    }
}

/// `icons_and_text`: the widget's first icon, then today's label.
fn with_label(icon: Icon, label: String, color: Color32) -> Vec<Part> {
    vec![Part::Icon(icon, color), Part::Text(label, color)]
}

/// The colour of the AI's mark while something in the chat waits for the user.
pub(super) fn ai_color(snapshot: &StateSnapshot, theme: &ResolvedTheme) -> Option<Color32> {
    (snapshot.ai.chat.needs_you && !snapshot.privacy.active).then_some(theme.accent)
}

/// Paints the notification bell ending at `right` (buffer px) and returns the right edge of
/// the next widget. The bell has no wording of its own, so it is an icon in every style.
pub(super) fn paint_bell(
    p: &mut BarPainter<'_, '_>,
    snapshot: &StateSnapshot,
    frame: &BarFrame<'_>,
    right: u32,
    badge: Badge,
    regions: &mut BarHitRegions,
) -> u32 {
    let parts = bell_parts(badge, p.theme);
    let icon_h = icon_px(p.size_px, p.canvas.height(), p.scale);
    let highlight = snapshot.config.bar.style != BarStyle::Text;
    let mut place = Placer {
        hover: frame.hover.map(|x| p.px(x)),
        p,
        right,
        icon_h,
    };
    regions.notify = Some(place.place(&parts, highlight));
    place.right
}

/// Paints everything left of the bell in the icon styles, ending at `right` (buffer px).
/// Returns the left edge of the leftmost widget; the spans go into `regions` (buffer px).
pub(super) fn paint(
    p: &mut BarPainter<'_, '_>,
    snapshot: &StateSnapshot,
    frame: &BarFrame<'_>,
    right: u32,
    regions: &mut BarHitRegions,
) -> u32 {
    let theme = *p.theme;
    let labels = snapshot.config.bar.style == BarStyle::IconsAndText;
    let blackout = snapshot.privacy.active;
    let icon_h = icon_px(p.size_px, p.canvas.height(), p.scale);
    let hover = frame.hover.map(|x| p.px(x));
    let gap = p.px(SEGMENT_GAP);
    let mut place = Placer {
        p,
        right,
        icon_h,
        hover,
    };

    let power = if labels {
        format_power_pill(snapshot, &theme).map(|(label, color)| {
            let pct = snapshot.power.battery_pct.unwrap_or(0);
            let mark = state::power_mark(&snapshot.power);
            with_label(Icon::Battery { pct, mark }, label, color)
        })
    } else {
        power_parts(&snapshot.power, &theme)
    };
    regions.power = power.map(|parts| place.place(&parts, true));

    let audio = if labels {
        format_audio_pill(snapshot, &theme).map(|(label, color)| {
            let a = &snapshot.audio;
            let level = state::volume_level(a.sink_volume_pct, a.sink_muted);
            with_label(Icon::Speaker(level), label, color)
        })
    } else {
        audio_parts(&snapshot.audio, &theme)
    };
    regions.audio = audio.map(|parts| place.place(&parts, true));

    // Stay awake (`trellis-awake`, `Super+Shift+A`, or an app's idle inhibitor): always there.
    let cup = stay_awake::icon(frame.stay_awake);
    let color = stay_awake::color(cup, &theme);
    let cup = if labels {
        let label = stay_awake::label(frame.stay_awake).to_owned();
        with_label(Icon::Awake(cup), label, color)
    } else {
        vec![Part::Icon(Icon::Awake(cup), color)]
    };
    regions.awake = Some(place.place(&cup, true));

    regions.night = frame.night.map(|mark| {
        let (icon, color) = (Icon::Night(mark), mark.color(&theme));
        let parts = if labels {
            with_label(icon, mark.label().to_owned(), color)
        } else {
            vec![Part::Icon(icon, color)]
        };
        place.place(&parts, true)
    });

    let tools = if labels {
        with_label(Icon::Tools, "Tools".to_owned(), theme.muted)
    } else {
        vec![Part::Icon(Icon::Tools, theme.muted)]
    };
    regions.tools = Some(place.place(&tools, true));

    if snapshot.config.bar.has_module(BarModule::AiStatus) {
        let mut parts = ai_parts(&snapshot.ai, blackout, &theme);
        if labels {
            let color = if blackout {
                theme.privacy_indicator
            } else {
                theme.muted
            };
            parts.truncate(1);
            parts.push(Part::Text(format_ai_pill(snapshot), color));
        }
        if let Some(color) = ai_color(snapshot, &theme) {
            for part in &mut parts {
                let (Part::Icon(_, old) | Part::Text(_, old)) = part;
                *old = color;
            }
        }
        regions.ai = Some(place.place(&parts, true));
    }

    let right = place.right;
    paint_alerts(p, snapshot, right).saturating_add(gap)
}

#[cfg(test)]
mod tests;
