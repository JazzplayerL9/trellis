//! Layout and drawing of a menu page. Lengths are in logical pixels until [`draw`], which works
//! in buffer pixels.

use trellis_proto::config::TrellisConfig;

use super::model::{LineKind, Model};
use crate::canvas::Canvas;
use crate::text::{TextRenderer, font_px};
use crate::theme::ResolvedTheme;

/// Width of the menu for a screen `screen_width` wide: the launcher's 0.4, within reason.
#[must_use]
pub fn width_for(screen_width: u32) -> u32 {
    let wanted = screen_width.saturating_mul(2) / 5;
    wanted.max(360).min(screen_width.max(1))
}

/// Sizes taken from the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// Height of a row, as the launcher's.
    pub row: u32,
    /// Width of the border.
    pub border: u32,
}

impl Metrics {
    /// The launcher's sizes.
    #[must_use]
    pub fn from_config(config: &TrellisConfig) -> Self {
        Self {
            row: u32::from(config.bar.height_px).max(24),
            border: u32::from(config.theme.border_px),
        }
    }

    /// Height of the whole menu.
    #[must_use]
    pub fn height(self, model: &Model) -> u32 {
        let rows = model.lines().len().saturating_add(model.rows().len());
        let rows = u32::try_from(rows).unwrap_or(u32::MAX).saturating_add(1);
        rows.saturating_mul(self.row)
            .saturating_add(self.border.saturating_mul(2))
    }

    /// The selectable row at height `y`, if any.
    #[must_use]
    pub fn row_at(self, model: &Model, y: f64) -> Option<usize> {
        let above = u32::try_from(model.lines().len())
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        let top = f64::from(above.saturating_mul(self.row).saturating_add(self.border));
        (0..model.rows().len()).find(|index| {
            let index = u32::try_from(*index).unwrap_or(u32::MAX);
            let start = f64::from(index).mul_add(f64::from(self.row), top);
            y >= start && y < start + f64::from(self.row)
        })
    }
}

/// Draws the page over all of `pixels` (`Argb8888`, `size` in buffer pixels).
pub fn draw(
    pixels: &mut [u8],
    size: (u32, u32),
    scale: u32,
    metrics: Metrics,
    theme: &ResolvedTheme,
    text: &TextRenderer,
    model: &Model,
) {
    let (width, height) = size;
    let mut canvas = Canvas::new(pixels, width, height);
    let border = metrics.border.saturating_mul(scale);
    let row = metrics.row.saturating_mul(scale);
    let inner = width.saturating_sub(border.saturating_mul(2));
    canvas.fill_rect(0, 0, width, height, theme.accent);
    canvas.fill_rect(
        border,
        border,
        inner,
        height.saturating_sub(border.saturating_mul(2)),
        theme.background,
    );

    let px = font_px(theme.font_size_pt(), scale);
    let pad = row / 2;
    let mut top = border;
    let mut line = |label: &str, indent: u32, color, fill| {
        if let Some(fill) = fill {
            canvas.fill_rect(border, top, inner, row, fill);
        }
        let room = inner.saturating_sub(pad.saturating_mul(2).saturating_add(indent));
        let baseline = text.metrics(px).centered_baseline(top, row);
        let x = border.saturating_add(pad).saturating_add(indent);
        text.draw(
            &mut canvas,
            x,
            baseline,
            &text.ellipsize(label, px, room),
            px,
            color,
        );
        top = top.saturating_add(row);
    };

    line(&model.title(), 0, theme.accent, None);
    for (kind, label) in model.lines() {
        match kind {
            LineKind::Heading => line(&label, 0, theme.foreground, None),
            LineKind::Item => line(&label, pad, theme.foreground, None),
            LineKind::Note => line(&label, 0, theme.muted, None),
        }
    }
    for (index, label) in model.rows().into_iter().enumerate() {
        let picked = index == model.selected();
        match (picked, model.waiting()) {
            (true, false) => line(label, 0, theme.background, Some(theme.accent)),
            (true, true) => line(label, 0, theme.background, Some(theme.muted)),
            (false, true) => line(label, 0, theme.muted, None),
            (false, false) => line(label, 0, theme.foreground, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::power_menu::{MenuReply, PowerAction};

    use super::*;

    const METRICS: Metrics = Metrics { row: 30, border: 2 };

    #[test]
    fn rows_are_found_where_they_are_drawn() {
        let mut model = Model::default();
        assert_eq!(METRICS.height(&model), 6 * 30 + 4);
        assert_eq!(METRICS.row_at(&model, 10.0), None, "the title");
        assert_eq!(METRICS.row_at(&model, 32.0), Some(0));
        assert_eq!(METRICS.row_at(&model, 61.9), Some(0));
        assert_eq!(METRICS.row_at(&model, 152.0), Some(4));
        assert_eq!(METRICS.row_at(&model, 182.0), None, "the border");

        model.reply(MenuReply::Confirm {
            action: PowerAction::Restart,
            closes: vec!["a".to_owned(), "b".to_owned()],
            keeps: Vec::new(),
        });
        // Title, heading, two names, note: a click on a name is no answer.
        assert_eq!(METRICS.row_at(&model, 100.0), None);
        assert_eq!(METRICS.row_at(&model, 152.0), Some(0));
        assert_eq!(METRICS.row_at(&model, 182.0), Some(1));
    }

    #[test]
    fn the_selected_row_is_highlighted() -> Result<(), &'static str> {
        let model = Model::default();
        let theme = ResolvedTheme::from_config(&TrellisConfig::default().theme);
        let (width, height) = (400, METRICS.height(&model));
        let len = usize::try_from(width * height * 4).map_err(|_| "size")?;
        let mut pixels = vec![0_u8; len];
        let text = TextRenderer::pixel_fallback();
        draw(
            &mut pixels,
            (width, height),
            1,
            METRICS,
            &theme,
            &text,
            &model,
        );
        let canvas = Canvas::new(&mut pixels, width, height);
        let accent = canvas.pixel(0, 0).ok_or("border")?;
        assert_eq!(canvas.pixel(396, 40), Some(accent), "Lock is selected");
        assert_ne!(canvas.pixel(396, 70), Some(accent));
        Ok(())
    }

    #[test]
    fn the_menu_fits_every_screen() {
        assert_eq!(width_for(1500), 600);
        assert_eq!(width_for(640), 360);
        assert_eq!(width_for(300), 300);
    }
}
