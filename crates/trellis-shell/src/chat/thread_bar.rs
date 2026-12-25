//! The bar above the message box that says where the next question goes ([`super::thread`]).

use super::layout::{Fonts, Line, Tone, plain_lines};
use super::render::{Hit, Painter};
use super::thread::Thread;

/// The bar, laid out.
pub(super) struct ThreadBar {
    /// Where it starts; `bottom` when there is nothing to say.
    pub(super) top: u32,
    bottom: u32,
    lines: Vec<Line>,
    button: Option<&'static str>,
}

impl ThreadBar {
    /// Lays it out so that it ends at `bottom`; empty with `None`.
    pub(super) fn new(thread: Option<&Thread>, width: u32, bottom: u32, fonts: &Fonts) -> Self {
        let mut bar = Self {
            top: bottom,
            bottom,
            lines: Vec::new(),
            button: None,
        };
        let Some((thread, text)) = thread.and_then(|t| t.text().map(|text| (t, text))) else {
            return bar;
        };
        let room = width.saturating_sub((fonts.px(14) + fonts.px(9)) * 2);
        bar.lines = plain_lines(&text, Tone::Normal, room, fonts);
        bar.button = thread.next().button();
        let button = bar.button.map_or(0, |_| fonts.line_height() + fonts.px(10));
        let text: u32 = bar.lines.iter().map(|line| line.height).sum();
        bar.top = bottom.saturating_sub(text + button + fonts.px(9) * 2 + fonts.px(8));
        bar
    }

    /// Draws it, over whatever is there.
    pub(super) fn paint(&self, p: &mut Painter<'_, '_>, width: u32) {
        if self.lines.is_empty() {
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
        for line in &self.lines {
            p.line(x, i64::from(y), line);
            y += line.height;
        }
        if let Some(label) = self.button {
            let (gap, border) = (p.fonts.px(4), p.fonts.px(1));
            let button_w = p.fonts.width(label, false) + p.fonts.px(16);
            let around = (
                x.saturating_sub(border),
                (y + gap).saturating_sub(border),
                button_w + border * 2,
                row + p.fonts.px(4) + border * 2,
            );
            p.rounded(around, 6, theme.muted);
            p.button(x + button_w, y + gap, label, theme.foreground, Hit::Switch);
        }
    }
}
