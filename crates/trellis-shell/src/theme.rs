//! Live conversion from declarative TOML [`trellis_proto::config::ThemeConfig`] tokens
//! to `egui` colors and visuals.

use std::time::{Duration, Instant};

use egui::{Color32, Context, FontId, TextStyle, Visuals};
use trellis_proto::config::{RgbaColor, ThemeConfig};
use trellis_proto::daylight::Daylight;

/// How often [`LiveTheme`] looks whether it is day or night.
const LOOK_EVERY: Duration = Duration::from_secs(1);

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

    /// The colors of `cfg` at this time of day (see [`trellis_proto::daylight`]).
    #[must_use]
    pub fn current(cfg: &ThemeConfig) -> Self {
        Self::from_config(&cfg.now())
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

/// The colors of a config that change with day and night while a surface is open.
#[derive(Debug, Clone)]
pub struct LiveTheme {
    config: ThemeConfig,
    colors: ResolvedTheme,
    next: Option<Instant>,
}

impl LiveTheme {
    /// The colors of `config` now.
    #[must_use]
    pub fn new(config: ThemeConfig) -> Self {
        Self {
            colors: ResolvedTheme::current(&config),
            config,
            next: None,
        }
    }

    /// What to draw with.
    #[must_use]
    pub const fn colors(&self) -> &ResolvedTheme {
        &self.colors
    }

    /// Takes over another config, such as the bar's latest snapshot. Cheap if it is the same.
    pub fn set_config(&mut self, config: &ThemeConfig) {
        if self.config != *config {
            self.config = config.clone();
            self.next = None;
        }
    }

    /// Looks at most once a second whether the colors have changed. `true`: draw again.
    pub fn poll(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + LOOK_EVERY);
        self.show(self.config.light_now())
    }

    /// The longest an event loop may sleep and still show the change in good time; `None`
    /// (sleep as long as you like) if the colors never change.
    #[must_use]
    pub const fn longest_sleep(&self) -> Option<Duration> {
        if self.config.follows_daylight() {
            Some(Duration::from_secs(20))
        } else {
            None
        }
    }

    fn show(&mut self, light: Daylight) -> bool {
        let colors = ResolvedTheme::from_config(&self.config.under(light));
        let changed = colors != self.colors;
        self.colors = colors;
        changed
    }
}

fn parse_or(hex: &str, fallback: Color32) -> Color32 {
    RgbaColor::parse_hex("theme", hex).map_or(fallback, |c| {
        Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
    })
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
    use trellis_proto::daylight::Schedule;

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

    /// The light at noon and at midnight.
    fn lights() -> Option<[Daylight; 2]> {
        let time = |h| NaiveTime::from_hms_opt(h, 0, 0);
        let times = Schedule::Times {
            day: time(7)?,
            night: time(19)?,
        };
        let midnight = DateTime::from_timestamp(1_700_006_400, 0)?;
        Some([
            times.at(midnight + TimeDelta::hours(12), &Utc),
            times.at(midnight, &Utc),
        ])
    }

    #[test]
    fn colors_follow_day_and_night() -> Result<(), &'static str> {
        let [day, night] = lights().ok_or("times")?;
        let mut live = LiveTheme::new(ThemeConfig::default());
        let green = live.colors().accent;
        assert!(!live.show(night) && live.longest_sleep().is_none());

        live.set_config(&ThemeConfig {
            accent_night: Some("#f0b067".to_owned()),
            ..ThemeConfig::default()
        });
        assert!(live.longest_sleep().is_some());
        let _ = live.show(day);
        assert_eq!(live.colors().accent, green);
        assert!(live.show(night));
        assert_eq!(live.colors().accent, Color32::from_rgb(0xf0, 0xb0, 0x67));
        assert!(!live.show(night), "nothing new to draw");
        assert!(live.show(day));
        assert_eq!(live.colors().accent, green);
        Ok(())
    }

    #[test]
    fn a_poll_looks_once_a_second_and_at_once_after_a_config_change() {
        let mut live = LiveTheme::new(ThemeConfig::default());
        let now = Instant::now();
        assert!(!live.poll(now));
        // As if the colors were out of date: seen only when the next look is due.
        live.colors.accent = Color32::BLACK;
        assert!(!live.poll(now + Duration::from_millis(900)));
        assert!(live.poll(now + LOOK_EVERY));
        live.set_config(&ThemeConfig {
            accent: "#123456".to_owned(),
            ..ThemeConfig::default()
        });
        assert!(live.poll(now + LOOK_EVERY));
        assert_eq!(live.colors().accent, Color32::from_rgb(0x12, 0x34, 0x56));
    }
}
