//! The colours of the desktop, for egui.

use egui::{Color32, Context, CornerRadius, FontId, Stroke, TextStyle, Visuals};
use trellis_proto::TrellisConfig;
use trellis_proto::config::{RgbaColor, ThemeConfig};
use trellis_proto::xdg::{BaseDir, trellis_path};

/// The `[theme]` of the user's `trellis.toml`, or the usual one if there is none or it has a
/// mistake, which is not this window's to report.
#[must_use]
pub fn user_theme() -> ThemeConfig {
    let read = |name: &str| std::fs::read_to_string(trellis_path(BaseDir::Config, name)?).ok();
    read("trellis.toml")
        .or_else(|| read("config.toml"))
        .and_then(|text| TrellisConfig::parse_and_validate(&text).ok())
        .map(|config| config.theme)
        .unwrap_or_default()
}

fn color(hex: &str, otherwise: Color32) -> Color32 {
    RgbaColor::parse_hex("theme", hex).map_or(otherwise, |c| Color32::from_rgb(c.r, c.g, c.b))
}

/// `a` with `part` of `b`.
fn blend(a: Color32, b: Color32, part: f32) -> Color32 {
    a.lerp_to_gamma(b, part)
}

/// Gives `ctx` the colours and text size of `theme`.
pub fn apply(ctx: &Context, theme: &ThemeConfig) {
    let background = color(&theme.background, Color32::from_rgb(0x1c, 0x20, 0x1d));
    let text = color(&theme.foreground, Color32::from_rgb(0xe6, 0xeb, 0xe4));
    let accent = color(&theme.accent, Color32::from_rgb(0x7e, 0xa8, 0x7b));
    let light = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
    let mut visuals = if light(background) > light(text) {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    visuals.panel_fill = background;
    visuals.window_fill = blend(background, text, 0.06);
    visuals.extreme_bg_color = blend(background, text, 0.03);
    visuals.faint_bg_color = blend(background, text, 0.05);
    visuals.weak_text_color = Some(blend(background, text, 0.72));
    visuals.selection.bg_fill = blend(background, accent, 0.4);
    visuals.selection.stroke = Stroke::new(1.0, text);
    visuals.error_fg_color = color(&theme.urgent, Color32::from_rgb(0xd9, 0x77, 0x57));
    visuals.slider_trailing_fill = true;
    let widgets = &mut visuals.widgets;
    for (state, part) in [
        (&mut widgets.noninteractive, 0.0),
        (&mut widgets.inactive, 0.1),
        (&mut widgets.hovered, 0.18),
        (&mut widgets.active, 0.26),
        (&mut widgets.open, 0.14),
    ] {
        state.corner_radius = CornerRadius::same(6);
        state.fg_stroke.color = text;
        if part > 0.0 {
            state.bg_fill = blend(background, text, part);
            state.weak_bg_fill = state.bg_fill;
        }
    }
    widgets.noninteractive.bg_stroke.color = blend(background, text, 0.14);
    ctx.set_visuals(visuals);
    let size = theme.font_size_pt.clamp(9.0, 24.0);
    ctx.all_styles_mut(|style| {
        for (kind, factor) in [
            (TextStyle::Body, 1.08),
            (TextStyle::Button, 1.08),
            (TextStyle::Small, 0.92),
            (TextStyle::Heading, 1.7),
        ] {
            style
                .text_styles
                .insert(kind, FontId::proportional(size * factor));
        }
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.slider_width = 200.0;
    });
}
