//! Pure tables from the desktop state to icons, colours and the text kept beside them.

use egui::Color32;
use trellis_proto::{
    AiProviderMode, AiStatusState, AudioState, BatteryStatus, PowerState, VoiceState,
};

use super::{AiIcon, AwakeIcon, BellIcon, Icon, PowerMark, VolumeLevel};
use crate::notify::Badge;
use crate::theme::ResolvedTheme;

/// Charge at or below which a discharging battery takes the warning colour.
pub const LOW_BATTERY_PCT: u8 = 20;

/// One element of a bar segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// An icon in one colour.
    Icon(Icon, Color32),
    /// Text in one colour.
    Text(String, Color32),
}

/// Volume steps: silent at 0, then thirds; above 100% stays at the top.
#[must_use]
pub const fn volume_level(pct: u16, muted: bool) -> VolumeLevel {
    match (muted, pct) {
        (true, _) => VolumeLevel::Muted,
        (_, 0) => VolumeLevel::Silent,
        (_, 1..=33) => VolumeLevel::Low,
        (_, 34..=66) => VolumeLevel::Medium,
        _ => VolumeLevel::High,
    }
}

/// Whether there is any audio state worth showing (no sink and no recording: nothing).
#[must_use]
pub const fn audio_shown(a: &AudioState) -> bool {
    a.default_sink_name.is_some()
        || a.sink_volume_pct != 0
        || a.sink_muted
        || a.active_capture_streams != 0
}

/// Bolt while charging; plug while on external power without charging.
#[must_use]
pub const fn power_mark(p: &PowerState) -> PowerMark {
    match p.battery_status {
        BatteryStatus::Charging => PowerMark::Charging,
        BatteryStatus::Full | BatteryStatus::NotCharging => PowerMark::Plugged,
        BatteryStatus::Discharging => PowerMark::None,
        BatteryStatus::Unknown => {
            if p.on_ac_power {
                PowerMark::Plugged
            } else {
                PowerMark::None
            }
        }
    }
}

/// Warning when low, accent on external power, otherwise the bar's secondary colour.
#[must_use]
pub fn battery_color(p: &PowerState, theme: &ResolvedTheme) -> Color32 {
    let low = p.battery_pct.is_some_and(|pct| pct <= LOW_BATTERY_PCT);
    match p.battery_status {
        BatteryStatus::Discharging if low => theme.urgent,
        BatteryStatus::Charging | BatteryStatus::Full => theme.accent,
        _ => theme.muted,
    }
}

/// The AI icon.
#[must_use]
pub fn ai_icon(ai: &AiStatusState, blackout: bool) -> AiIcon {
    if blackout || ai.voice_state == VoiceState::BlackoutSevered {
        return AiIcon::Off;
    }
    match ai.provider_mode {
        AiProviderMode::Cloud => AiIcon::Ready,
        AiProviderMode::Local => AiIcon::Local,
        AiProviderMode::Offline => AiIcon::Offline,
    }
}

/// The name of the AI that would answer; `None` when nothing would.
#[must_use]
pub fn ai_name(ai: &AiStatusState, blackout: bool) -> Option<&'static str> {
    match ai_icon(ai, blackout) {
        AiIcon::Ready => Some(match ai.model_label.as_str() {
            "claude" => "Claude",
            // It cannot see or control the desktop (`AiProvider::sees_desktop`).
            "gemini" => "Gemini (chat only)",
            _ => "Cloud",
        }),
        AiIcon::Local => Some("Local"),
        AiIcon::Offline | AiIcon::Off => None,
    }
}

/// The cup for a stay-awake label ([`trellis_proto::stay_awake::AwakeStatus::bar_label`]).
/// An unknown label still means something keeps the machine awake: the plain cup.
#[must_use]
pub fn awake_icon(label: &str) -> AwakeIcon {
    match label {
        "Awake: no sleep" => AwakeIcon::NoSleep,
        "Awake (app)" => AwakeIcon::App,
        _ => AwakeIcon::Idle,
    }
}

/// Volume: speaker and percentage, plus a warning-coloured microphone while one is recorded.
/// The percentage stays while muted, so the widget does not shrink away from the pointer that
/// just clicked it.
#[must_use]
pub fn audio_parts(a: &AudioState, theme: &ResolvedTheme) -> Option<Vec<Part>> {
    if !audio_shown(a) {
        return None;
    }
    let level = volume_level(a.sink_volume_pct, a.sink_muted);
    let mut parts = vec![
        Part::Icon(Icon::Speaker(level), theme.muted),
        Part::Text(format!("{}%", a.sink_volume_pct), theme.muted),
    ];
    if a.is_mic_hot() {
        parts.push(Part::Icon(Icon::Mic, theme.urgent));
    }
    Some(parts)
}

/// Battery and percentage, then the power profile. A battery at 100% on external power says so
/// with the icon alone.
#[must_use]
pub fn power_parts(p: &PowerState, theme: &ResolvedTheme) -> Option<Vec<Part>> {
    let pct = p.battery_pct?;
    let color = battery_color(p, theme);
    let mark = power_mark(p);
    let mut parts = vec![Part::Icon(Icon::Battery { pct, mark }, color)];
    if pct < 100 || mark == PowerMark::None {
        parts.push(Part::Text(format!("{pct}%"), color));
    }
    parts.push(Part::Icon(Icon::Profile(p.profile), theme.muted));
    Some(parts)
}

/// The bell, and how many notifications are unread. Do-not-disturb keeps the count but not the
/// accent colour.
#[must_use]
pub fn bell_parts(badge: Badge, theme: &ResolvedTheme) -> Vec<Part> {
    let (icon, color) = match (badge.dnd, badge.unread) {
        (true, _) => (BellIcon::Off, theme.muted),
        (false, 0) => (BellIcon::Quiet, theme.muted),
        (false, _) => (BellIcon::Unread, theme.accent),
    };
    let mut parts = vec![Part::Icon(Icon::Bell(icon), color)];
    match badge.unread {
        0 => {}
        n @ 1..=99 => parts.push(Part::Text(n.to_string(), color)),
        _ => parts.push(Part::Text("99+".to_owned(), color)),
    }
    parts
}

/// AI icon and name, or what the AI is doing; the privacy colour while cut off.
#[must_use]
pub fn ai_parts(ai: &AiStatusState, blackout: bool, theme: &ResolvedTheme) -> Vec<Part> {
    let icon = ai_icon(ai, blackout);
    let color = match icon {
        AiIcon::Off => theme.privacy_indicator,
        _ => theme.muted,
    };
    let mut parts = vec![Part::Icon(Icon::Ai(icon), color)];
    let word = ai.chat.word().filter(|_| icon != AiIcon::Off);
    if let Some(name) = word.or_else(|| ai_name(ai, blackout)) {
        parts.push(Part::Text(name.to_owned(), color));
    }
    parts
}
