//! The full words behind the icons, for the hover tooltips.

use trellis_proto::{AiStatusState, AudioState, BatteryStatus, PowerProfile, PowerState};

use super::state::{ai_icon, ai_name, awake_icon};
use super::{AiIcon, AwakeIcon};
use crate::notify::Badge;

/// `Volume 80%`, `Muted (volume 80%)`, with the microphone when it is being recorded.
#[must_use]
pub fn audio(a: &AudioState) -> String {
    let vol = if a.sink_muted {
        format!("Muted (volume {}%)", a.sink_volume_pct)
    } else {
        format!("Volume {}%", a.sink_volume_pct)
    };
    if a.is_mic_hot() {
        format!("{vol} \u{b7} Microphone in use")
    } else {
        vol
    }
}

/// `Battery full, plugged in · Performance mode`.
#[must_use]
pub fn power(p: &PowerState) -> String {
    let profile = match p.profile {
        PowerProfile::PowerSaver => "Power saver mode",
        PowerProfile::Balanced => "Balanced mode",
        PowerProfile::Performance => "Performance mode",
    };
    let Some(pct) = p.battery_pct else {
        return profile.to_owned();
    };
    let battery = match p.battery_status {
        BatteryStatus::Full if pct >= 100 => "Battery full, plugged in".to_owned(),
        BatteryStatus::Full => format!("Battery full ({pct}%), plugged in"),
        BatteryStatus::Charging => format!("Battery {pct}%, charging"),
        BatteryStatus::NotCharging => format!("Battery {pct}%, plugged in, not charging"),
        BatteryStatus::Unknown if p.on_ac_power => format!("Battery {pct}%, plugged in"),
        BatteryStatus::Discharging | BatteryStatus::Unknown => format!("Battery {pct}%"),
    };
    format!("{battery} \u{b7} {profile}")
}

/// What the AI icon means.
#[must_use]
pub fn ai(ai: &AiStatusState, blackout: bool) -> String {
    if !blackout && ai.chat.needs_you {
        return "Something in the AI chat waits for you \u{b7} Click to open it".to_owned();
    }
    if !blackout && ai.chat.unseen {
        return "There is an answer in the AI chat \u{b7} Click to open it".to_owned();
    }
    match (ai_icon(ai, blackout), ai_name(ai, blackout)) {
        (AiIcon::Ready, _) if ai.model_label == "gemini" => {
            "AI ready: Gemini (chat only: it can't see or control the desktop)".to_owned()
        }
        (AiIcon::Ready, Some(name)) => format!("AI ready: {name}"),
        (AiIcon::Local, _) => "AI ready: local model".to_owned(),
        (AiIcon::Off, _) => "AI off during Privacy Blackout".to_owned(),
        _ => "AI offline: no provider available".to_owned(),
    }
}

/// What the cup means, for the bar's stay-awake `label`.
#[must_use]
pub fn awake(label: &str) -> &'static str {
    match awake_icon(label) {
        AwakeIcon::NoSleep => "Staying awake: no idle lock, no sleep",
        AwakeIcon::Idle => "Staying awake: no idle lock, sleep still allowed",
        AwakeIcon::App => "Kept awake by an app",
    }
}

/// `3 notifications`, with a note while do-not-disturb is on.
#[must_use]
pub fn notifications(badge: Badge) -> String {
    let count = match badge.unread {
        0 => "No new notifications".to_owned(),
        1 => "1 notification".to_owned(),
        n => format!("{n} notifications"),
    };
    if badge.dnd {
        format!("{count} \u{b7} Do not disturb")
    } else {
        count
    }
}

/// The tools drawer.
pub const TOOLS: &str = "Tools";
