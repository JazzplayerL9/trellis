//! The colors of the shell.
//!
//! [`ResolvedTheme`] and [`LiveTheme`] are from `trellis-lock`, which has to work without the shell.
//! Here is their use in an `egui` window.

use egui::{Context, FontId, TextStyle, Visuals};

pub use trellis_lock::theme::*;

/// Applies the palette and base typography of `theme` to an [`egui::Context`].
pub fn apply_to_ctx(theme: &ResolvedTheme, ctx: &Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = theme.background;
    visuals.window_fill = theme.background;
    visuals.override_text_color = Some(theme.foreground);
    ctx.set_visuals(visuals);

    let pt = theme.font_size_pt();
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
