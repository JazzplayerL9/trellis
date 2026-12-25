//! What the panel shows above the message box while the user is talking.
//!
//! The recording banner is up exactly as long as the microphone is open, in the colour of
//! warnings, with a meter that moves: a glance tells whether it is on and whether it hears.

use super::super::layout::{Fonts, Line, Tone, plain_lines};
use super::super::render::{Hit, Painter};
use super::{METER_BARS, Status};

const UNMUTE: &str = "Unmute the microphone";

/// The banner, laid out above the message box.
pub(in crate::chat) struct Banner {
    /// Where it starts; `bottom` when there is nothing to show.
    pub(in crate::chat) top: u32,
    bottom: u32,
    lines: Vec<Line>,
}

impl Banner {
    /// Lays `status` out so that it ends at `bottom`.
    pub(in crate::chat) fn new(status: &Status, width: u32, bottom: u32, fonts: &Fonts) -> Self {
        let (text, tone) = match status {
            Status::Idle => {
                return Self {
                    top: bottom,
                    bottom,
                    lines: Vec::new(),
                };
            }
            Status::Recording { .. } => ("Let go to finish \u{b7} Esc cancels", Tone::Muted),
            Status::Recognising => (
                "Working out what you said\u{2026} Esc cancels.",
                Tone::Normal,
            ),
            Status::Trouble { text, .. } => (text.as_str(), Tone::Normal),
        };
        let room = width.saturating_sub((fonts.px(14) + fonts.px(9)) * 2);
        let lines = plain_lines(text, tone, room, fonts);
        let extra = match status {
            Status::Recording { .. } => fonts.line_height(),
            Status::Trouble { muted: true, .. } => fonts.line_height() + fonts.px(10),
            _ => 0,
        };
        let text_h: u32 = lines.iter().map(|line| line.height).sum();
        let height = text_h + extra + fonts.px(9) * 2 + fonts.px(8);
        Self {
            top: bottom.saturating_sub(height),
            bottom,
            lines,
        }
    }

    /// Draws it, over whatever is there.
    pub(in crate::chat) fn paint(&self, p: &mut Painter<'_, '_>, status: &Status, width: u32) {
        if *status == Status::Idle {
            return;
        }
        let (pad, inner, row) = (p.fonts.px(14), p.fonts.px(9), p.fonts.line_height());
        let theme = p.theme;
        let height = self.bottom.saturating_sub(self.top);
        p.canvas
            .fill_rect(0, self.top, width, height, theme.background);
        let box_w = width.saturating_sub(pad * 2);
        let box_h = height.saturating_sub(p.fonts.px(8));
        p.rounded((pad, self.top, box_w, box_h), 8, theme.panel_surface());
        let x = pad + inner;
        let mut y = self.top + inner;
        if let Status::Recording { seconds, levels } = status {
            let meter_w = box_w.saturating_sub(inner * 2);
            paint_meter(p, (x, y, meter_w), *seconds, levels);
            y += row;
        }
        for line in &self.lines {
            p.line(x, i64::from(y), line);
            y += line.height;
        }
        if matches!(status, Status::Trouble { muted: true, .. }) {
            let button_w = p.fonts.width(UNMUTE, false) + p.fonts.px(16);
            let top = y + p.fonts.px(4);
            p.rounded((x, top, button_w, row + p.fonts.px(4)), 6, theme.background);
            p.button(x + button_w, top, UNMUTE, theme.accent, Hit::Unmute);
        }
    }
}

/// A dot, "Listening", the time, and the newest levels at the right end.
fn paint_meter(
    p: &mut Painter<'_, '_>,
    (x, top, width): (u32, u32, u32),
    seconds: u64,
    levels: &[f32],
) {
    let theme = p.theme;
    let row = p.fonts.line_height();
    let dot = p.fonts.px(10);
    p.rounded(
        (x, top + (row.saturating_sub(dot)) / 2, dot, dot),
        5,
        theme.urgent,
    );
    let label = format!("Listening {}:{:02}", seconds / 60, seconds % 60);
    p.text(
        x + dot + p.fonts.px(8),
        top,
        &label,
        false,
        theme.foreground,
    );
    let (bar, step) = (p.fonts.px(2), p.fonts.px(4));
    let bars = u32::try_from(METER_BARS).unwrap_or(0);
    let left = (x + width).saturating_sub(bars * step);
    let tallest = row.saturating_sub(p.fonts.px(4));
    for (i, level) in (0_u32..).zip(levels) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let height = ((level.clamp(0.0, 1.0) * tallest as f32) as u32).max(p.fonts.px(2));
        let y = top + (row.saturating_sub(height)) / 2;
        p.canvas
            .fill_rect(left + i * step, y, bar, height, theme.urgent);
    }
}
