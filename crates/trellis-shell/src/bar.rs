//! Immediate-mode `egui` status bar renderer and pure formatting helpers.

use egui::{Align, Frame, Layout, Margin, Panel, RichText, Ui};
use trellis_proto::{
    AiProviderMode, AiStatusState, HealthSeverity, OutputState, StateSnapshot, VoiceState,
    config::BarModule,
};

use crate::theme::ResolvedTheme;

/// Visual state of a single 1–9 tag slot in the status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagVisual {
    /// Currently visible on the active output.
    Selected,
    /// Contains an urgent window requesting attention.
    Urgent,
    /// Contains one or more windows on a non-selected tag.
    Occupied,
    /// Empty and unselected.
    Empty,
}

/// Computes the visual state of 1-based tag `tag` (`1..=9`) for `output`.
#[must_use]
pub const fn tag_visual_state(output: &OutputState, tag: u8) -> TagVisual {
    if tag < 1 || tag > 9 {
        return TagVisual::Empty;
    }
    let bit = 1_u16 << (tag - 1);
    if (output.urgent_tags & bit) != 0 {
        TagVisual::Urgent
    } else if (output.selected_tags & bit) != 0 {
        TagVisual::Selected
    } else if (output.occupied_tags & bit) != 0 {
        TagVisual::Occupied
    } else {
        TagVisual::Empty
    }
}

/// Formats the built-in AI Status & Quota pill label for the status bar.
#[must_use]
pub fn format_ai_pill(ai: &AiStatusState, privacy_active: bool) -> String {
    if privacy_active {
        return "AI: BLACKOUT".to_owned();
    }
    let mode = match ai.provider_mode {
        AiProviderMode::Offline => "offline",
        AiProviderMode::Local => "local",
        AiProviderMode::Cloud => "cloud",
    };
    let voice = match ai.voice_state {
        VoiceState::Off => "",
        VoiceState::WakeWordArmed => " [mic:armed]",
        VoiceState::WorkshopActive => " [workshop]",
        VoiceState::Listening => " [mic:on]",
        VoiceState::BlackoutSevered => " [mic:cut]",
    };
    ai.quota_remaining_pct.map_or_else(
        || format!("AI:{mode}{voice}"),
        |pct| format!("AI:{mode} {pct}%{voice}"),
    )
}

/// Returns the most recent warning or error health message, if any.
#[must_use]
pub fn latest_health_alert(snapshot: &StateSnapshot) -> Option<&str> {
    snapshot
        .recent_health
        .iter()
        .rev()
        .find(|ev| matches!(ev.severity, HealthSeverity::Warning | HealthSeverity::Error))
        .map(|ev| ev.message.as_str())
}

/// Renders the Trellis immediate-mode status bar for a single frame.
pub fn render_status_bar(
    ui: &mut Ui,
    snapshot: &StateSnapshot,
    theme: &ResolvedTheme,
    clock_text: &str,
    connected: bool,
) {
    let default_output = OutputState::default();
    let active_output = snapshot
        .wm
        .focused_output
        .as_deref()
        .and_then(|name| snapshot.wm.outputs.iter().find(|o| o.name == name))
        .or_else(|| snapshot.wm.outputs.first())
        .unwrap_or(&default_output);

    let frame = Frame::NONE
        .fill(theme.background)
        .inner_margin(Margin::symmetric(10, 4));

    Panel::top("trellis_status_bar")
        .frame(frame)
        .exact_size(f32::from(snapshot.config.bar.height_px))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                // Left section: 1..=9 tags + dwl layout symbol.
                if snapshot.config.bar.has_module(BarModule::Tags) {
                    for tag in 1..=9_u8 {
                        let visual = tag_visual_state(active_output, tag);
                        let (fg, bg) = match visual {
                            TagVisual::Selected => (theme.background, theme.accent),
                            TagVisual::Urgent => (theme.background, theme.urgent),
                            TagVisual::Occupied => (theme.foreground, egui::Color32::TRANSPARENT),
                            TagVisual::Empty => (theme.muted, egui::Color32::TRANSPARENT),
                        };
                        let label = RichText::new(format!(" {tag} "))
                            .monospace()
                            .color(fg)
                            .background_color(bg);
                        ui.label(label);
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(active_output.layout.symbol())
                            .monospace()
                            .color(theme.muted),
                    );
                }

                // Center section: focused window title.
                if snapshot.config.bar.has_module(BarModule::WindowTitle) {
                    ui.separator();
                    let title = active_output
                        .focused_title
                        .as_deref()
                        .unwrap_or("Trellis Desktop");
                    ui.label(RichText::new(title).color(theme.foreground));
                }

                // Right section: clock, AI status pill, privacy badge, health alert.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if snapshot.config.bar.has_module(BarModule::Clock) {
                        ui.label(
                            RichText::new(clock_text)
                                .monospace()
                                .color(theme.foreground),
                        );
                        ui.separator();
                    }

                    if snapshot.config.bar.has_module(BarModule::AiStatus) {
                        let pill = format_ai_pill(&snapshot.ai, snapshot.privacy.active);
                        let color = if snapshot.privacy.active {
                            theme.privacy_indicator
                        } else {
                            theme.accent
                        };
                        ui.label(RichText::new(pill).monospace().color(color));
                        ui.separator();
                    }

                    if snapshot.privacy.active {
                        ui.label(
                            RichText::new(" PRIVACY BLACKOUT ")
                                .monospace()
                                .color(theme.background)
                                .background_color(theme.privacy_indicator),
                        );
                        ui.separator();
                    }

                    if !connected {
                        ui.label(
                            RichText::new(" supervisor:reconnecting ")
                                .monospace()
                                .color(theme.background)
                                .background_color(theme.urgent),
                        );
                    } else if let Some(alert) = latest_health_alert(snapshot) {
                        ui.label(
                            RichText::new(format!(" ! {alert} "))
                                .monospace()
                                .color(theme.urgent),
                        );
                    }
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use trellis_proto::HealthEvent;

    use super::*;

    #[test]
    fn tag_visual_prioritizes_urgent_over_selected_and_occupied() {
        let out = OutputState {
            selected_tags: 0b0000_0001, // tag 1
            occupied_tags: 0b0000_0011, // tags 1, 2
            urgent_tags: 0b0000_0101,   // tags 1, 3
            ..OutputState::default()
        };
        assert_eq!(tag_visual_state(&out, 1), TagVisual::Urgent);
        assert_eq!(tag_visual_state(&out, 2), TagVisual::Occupied);
        assert_eq!(tag_visual_state(&out, 3), TagVisual::Urgent);
        assert_eq!(tag_visual_state(&out, 4), TagVisual::Empty);
        assert_eq!(tag_visual_state(&out, 0), TagVisual::Empty);
        assert_eq!(tag_visual_state(&out, 10), TagVisual::Empty);
    }

    #[test]
    fn ai_pill_reflects_privacy_blackout_provider_voice_and_quota() {
        let ai = AiStatusState {
            provider_mode: AiProviderMode::Cloud,
            model_label: "cloud".to_owned(),
            voice_state: VoiceState::WorkshopActive,
            quota_remaining_pct: Some(74),
            ..AiStatusState::default()
        };
        assert_eq!(format_ai_pill(&ai, false), "AI:cloud 74% [workshop]");
        assert_eq!(format_ai_pill(&ai, true), "AI: BLACKOUT");
    }

    #[test]
    fn latest_health_alert_returns_most_recent_warning_or_error_only() {
        let mut snap = StateSnapshot::default();
        assert_eq!(latest_health_alert(&snap), None);

        snap.recent_health.push(HealthEvent {
            seq: 1,
            timestamp: Utc::now(),
            source: "config".to_owned(),
            severity: HealthSeverity::Warning,
            message: "bad toml".to_owned(),
        });
        snap.recent_health.push(HealthEvent {
            seq: 2,
            timestamp: Utc::now(),
            source: "config".to_owned(),
            severity: HealthSeverity::Info,
            message: "info only".to_owned(),
        });
        assert_eq!(latest_health_alert(&snap), Some("bad toml"));
    }
}
