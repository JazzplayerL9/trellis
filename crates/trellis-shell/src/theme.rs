//! Live conversion from declarative TOML [`trellis_proto::config::ThemeConfig`] tokens
//! to `egui` colors and visuals.

use egui::{Color32, Context, FontId, TextStyle, Visuals};
use trellis_proto::config::{RgbaColor, ThemeConfig};

/// Pre-resolved `egui::Color32` palette derived from [`ThemeConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedTheme {
    /// Status bar and shell panel background color.
    pub background: Color32,
    /// Primary text color.
    pub foreground: Color32,
    /// Muted/inactive element text color.
    pub muted: Color32,
    /// Active accent highlight color.
    pub accent: Color32,
    /// Urgent attention / warning highlight color.
    pub urgent: Color32,
    /// Compositor/shell Privacy Blackout indicator color.
    pub privacy_indicator: Color32,
    /// Base UI font size in points.
    pub font_size_pt_tenths: u16,
}

impl ResolvedTheme {
    /// Slightly elevated surface color derived from `background` for cards and pills.
    #[must_use]
    pub const fn panel_surface(&self) -> Color32 {
        Color32::from_rgb(
            self.background.r().saturating_add(14),
            self.background.g().saturating_add(16),
            self.background.b().saturating_add(14),
        )
    }

    /// Resolves a [`ThemeConfig`] into `egui::Color32` values, falling back cleanly to
    /// readable defaults if any individual token fails parsing.
    #[must_use]
    pub fn from_config(cfg: &ThemeConfig) -> Self {
        let font_clamped = if cfg.font_size_pt.is_finite() {
            cfg.font_size_pt.clamp(8.0, 36.0)
        } else {
            13.0
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let font_size_pt_tenths = (font_clamped * 10.0).round() as u16;

        Self {
            background: parse_or(&cfg.background, Color32::from_rgb(0x1c, 0x20, 0x1d)),
            foreground: parse_or(&cfg.foreground, Color32::from_rgb(0xe6, 0xeb, 0xe4)),
            muted: parse_or(&cfg.muted, Color32::from_rgb(0x8f, 0x9b, 0x8e)),
            accent: parse_or(&cfg.accent, Color32::from_rgb(0x7e, 0xa8, 0x7b)),
            urgent: parse_or(&cfg.urgent, Color32::from_rgb(0xd9, 0x77, 0x57)),
            privacy_indicator: parse_or(
                &cfg.privacy_indicator,
                Color32::from_rgb(0xc4, 0x5c, 0x5c),
            ),
            font_size_pt_tenths,
        }
    }

    /// Returns the resolved base font size in points.
    #[must_use]
    pub fn font_size_pt(&self) -> f32 {
        f32::from(self.font_size_pt_tenths) / 10.0
    }

    /// Applies this palette and base typography to an [`egui::Context`].
    pub fn apply_to_ctx(&self, ctx: &Context) {
        let mut visuals = Visuals::dark();
        visuals.panel_fill = self.background;
        visuals.window_fill = self.background;
        visuals.override_text_color = Some(self.foreground);
        ctx.set_visuals(visuals);

        let pt = self.font_size_pt();
        ctx.all_styles_mut(|style| {
            style
                .text_styles
                .insert(TextStyle::Body, FontId::proportional(pt));
            style
                .text_styles
                .insert(TextStyle::Button, FontId::proportional(pt));
            style
                .text_styles
                .insert(TextStyle::Monospace, FontId::monospace(pt));
        });
    }
}

fn parse_or(hex: &str, fallback: Color32) -> Color32 {
    RgbaColor::parse_hex("theme", hex).map_or(fallback, |c| {
        Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_valid_theme_and_falls_back_gracefully_on_corrupted_hex() {
        let mut cfg = ThemeConfig::default();
        let resolved = ResolvedTheme::from_config(&cfg);
        assert_eq!(resolved.background, Color32::from_rgb(0x1c, 0x20, 0x1d));
        assert_eq!(resolved.font_size_pt_tenths, 130);

        cfg.accent = "not-a-color".to_owned();
        cfg.font_size_pt = f32::NAN;
        let fallback = ResolvedTheme::from_config(&cfg);
        assert_eq!(fallback.accent, Color32::from_rgb(0x7e, 0xa8, 0x7b));
        assert_eq!(fallback.font_size_pt_tenths, 130);
    }
}
