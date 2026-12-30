//! The bar's stay-awake cup: which icon it shows, what it says, what a click asks for, and its
//! menu. Pure tables; `layer_shell/awake_menu.rs` does the clicking and drawing.
//!
//! The compositor owns the state ([`trellis_proto::stay_awake`]). The cup only shows what the
//! compositor reports and never what was asked for, so it cannot claim that sleep is blocked
//! when `systemd-logind` refused.
//!
//! A left click goes round: off, no idle lock, no sleep either, the screen stays on
//! too, off. A right click opens the
//! menu with the same levels, an end for them, and "Screen off now" and "Lock now". A click or a
//! level chosen in the menu keeps an end that is already running; a time chosen while everything
//! is off starts with the level that only holds off the idle lock.
//!
//! # Research (Rule #5)
//! - **waybar**'s `idle_inhibitor` module (MIT, behaviour only): always on the bar, one icon per
//!   state, a click toggles it. Its inhibitor belongs to the bar's surface and ends with it.
//! - **KDE Plasma**'s power applet and **GNOME**'s Caffeine extension (GPL-2.0-or-later, behaviour
//!   only): name the app that keeps the computer awake, and offer times beside "no end".
//!
//! # The standard interfaces (Rule #10)
//! `zwp_idle_inhibit_manager_v1`, `org.freedesktop.ScreenSaver.Inhibit` and logind's `Inhibit`
//! all hold only for as long as whoever asked is there. The cup has to outlive a reload of the
//! bar, so it asks the compositor, which holds the logind lock itself.
//!
//! No code was copied.

use std::fmt::Write as _;

use egui::Color32;
use trellis_proto::stay_awake::{AwakeCommand, AwakeStatus, StayAwakeLevel, span_words};

use crate::status_icons::AwakeIcon;
use crate::theme::ResolvedTheme;
use crate::tray::menu_ui::{own_menu, own_row};
use crate::tray::{MenuNode, MenuSnapshot, MenuToggle};

/// The menu's item key; tray items are named after bus names, so none can be called this.
pub const MENU_KEY: &str = "trellis stay awake";

/// Longest app name shown, in characters.
const MAX_NAME_CHARS: usize = 32;

const OFF: i32 = 1;
const NO_LOCK: i32 = 2;
const NO_SLEEP: i32 = 3;
const NO_END: i32 = 4;
const SCREEN_OFF: i32 = 5;
const LOCK: i32 = 6;
const SCREEN_ON: i32 = 7;
/// The times in the menu: row id, words, seconds.
const TIMES: [(i32, &str, u64); 3] = [
    (10, "For 30 minutes", 30 * 60),
    (11, "For 1 hour", 60 * 60),
    (12, "For 2 hours", 2 * 60 * 60),
];

/// Seconds since the machine was started, with the time it slept: the clock of
/// [`AwakeStatus::until_boot_secs`].
#[must_use]
pub fn boot_secs() -> u64 {
    use rustix::time::{ClockId, clock_gettime};
    u64::try_from(clock_gettime(ClockId::Boottime).tv_sec).unwrap_or(0)
}

/// The cup for `status` (`None`: no compositor reports one).
#[must_use]
pub const fn icon(status: Option<&AwakeStatus>) -> AwakeIcon {
    let Some(s) = status else {
        return AwakeIcon::Off;
    };
    match s.level {
        StayAwakeLevel::Sleep if s.sleep_inhibitor_held => AwakeIcon::NoSleep,
        StayAwakeLevel::Screen if s.sleep_inhibitor_held => AwakeIcon::ScreenOn,
        StayAwakeLevel::Sleep | StayAwakeLevel::Screen if s.sleep_inhibitor_error.is_some() => {
            AwakeIcon::Refused
        }
        StayAwakeLevel::Screen | StayAwakeLevel::Sleep | StayAwakeLevel::Idle => AwakeIcon::Idle,
        StayAwakeLevel::Off if s.client_inhibitor_active => AwakeIcon::App,
        StayAwakeLevel::Off => AwakeIcon::Off,
    }
}

/// The colour of a cup, or of its label.
#[must_use]
pub const fn color(icon: AwakeIcon, theme: &ResolvedTheme) -> Color32 {
    match icon {
        AwakeIcon::Off => theme.muted,
        AwakeIcon::Refused => theme.urgent,
        AwakeIcon::Idle | AwakeIcon::NoSleep | AwakeIcon::ScreenOn | AwakeIcon::App => theme.accent,
    }
}

/// The bar's words for `status`.
#[must_use]
pub fn label(status: Option<&AwakeStatus>) -> &'static str {
    status.map_or("Awake: unknown", AwakeStatus::bar_label)
}

/// `level`, keeping the end that `status` has.
fn keep_end(level: StayAwakeLevel, status: &AwakeStatus) -> AwakeCommand {
    match status.until_boot_secs {
        Some(end) if level != StayAwakeLevel::Off => AwakeCommand::Until(level, end),
        _ => AwakeCommand::Set(level),
    }
}

/// What a left click asks for.
#[must_use]
pub fn click(status: &AwakeStatus) -> AwakeCommand {
    let next = match status.level {
        StayAwakeLevel::Off => StayAwakeLevel::Idle,
        StayAwakeLevel::Idle => StayAwakeLevel::Sleep,
        StayAwakeLevel::Sleep => StayAwakeLevel::Screen,
        StayAwakeLevel::Screen => StayAwakeLevel::Off,
    };
    keep_end(next, status)
}

/// Who keeps the computer awake without being asked by hand: a name, `an app` when it is not
/// known or `hide` is set (Privacy Blackout), or `None`.
fn keeper(status: &AwakeStatus, hide: bool) -> Option<String> {
    if !status.client_inhibitor_active {
        return None;
    }
    let first = status
        .client_app_ids
        .first()
        .filter(|name| !hide && !matches!(name.as_str(), "unknown" | "layer-shell"));
    let Some(name) = first else {
        return Some("an app".to_owned());
    };
    let mut shown: String = name.chars().take(MAX_NAME_CHARS).collect();
    if shown.len() < name.len() {
        shown.push('\u{2026}');
    }
    match status.client_app_ids.len() {
        0 | 1 => {}
        2 => shown.push_str(" and another app"),
        n => {
            let _ = write!(shown, " and {} other apps", n - 1);
        }
    }
    Some(shown)
}

/// `48 min left`, while the level has an end.
fn time_left(status: &AwakeStatus, boot_secs: u64) -> Option<String> {
    let left = status.secs_left(boot_secs)?;
    Some(format!("{} left", span_words(left)))
}

/// Seconds until [`tooltip`] and [`menu`] show another time left; `None` while they show none.
#[must_use]
pub fn words_change_in(status: &AwakeStatus, boot_secs: u64) -> Option<u64> {
    let left = status.secs_left(boot_secs)?;
    Some((left.saturating_sub(1) % 60).saturating_add(1))
}

/// What is on now and what a click does, one line each. `hide`: as in Privacy Blackout, name no
/// app.
#[must_use]
pub fn tooltip(status: Option<&AwakeStatus>, hide: bool, boot_secs: u64) -> String {
    let Some(s) = status else {
        return "Stay awake is not available right now".to_owned();
    };
    let app = keeper(s, hide);
    let icon = icon(status);
    let mut now = match (icon, &app, s.battery.released_at_pct) {
        (AwakeIcon::App, app, _) => {
            let app = app.as_deref().unwrap_or("an app");
            format!("Kept awake by {app}: won't lock when idle")
        }
        (AwakeIcon::Off, _, Some(pct)) => {
            format!("Stay awake turned itself off: battery at {pct}%")
        }
        (AwakeIcon::Off, _, None) => "Stay awake is off: locks and sleeps as usual".to_owned(),
        (AwakeIcon::NoSleep, ..) => "Won't lock or sleep, even with the lid closed".to_owned(),
        (AwakeIcon::ScreenOn, ..) => "Won't lock or sleep, and the screen stays on".to_owned(),
        (AwakeIcon::Refused, ..) => "Won't lock, but the system refused to block sleep".to_owned(),
        (AwakeIcon::Idle, ..) if s.level.blocks_sleep() => {
            "Won't lock; asking the system to block sleep".to_owned()
        }
        (AwakeIcon::Idle, ..) => "Won't lock when idle; can still sleep".to_owned(),
    };
    if let Some(left) = time_left(s, boot_secs) {
        now.push_str(" \u{b7} ");
        now.push_str(&left);
    }
    let mut lines = vec![now];
    if s.battery.warning && s.battery.release_pct > 0 {
        let pct = s.battery.release_pct;
        lines.push(format!("Battery low: turns itself off at {pct}%"));
    }
    if s.level != StayAwakeLevel::Off
        && let Some(app) = app
    {
        lines.push(format!("Also kept awake by {app}"));
    }
    let next = match (s.level, icon) {
        (StayAwakeLevel::Off, AwakeIcon::App) => "don't lock, even without it",
        (StayAwakeLevel::Off, _) => "don't lock when idle",
        (StayAwakeLevel::Idle, _) => "don't sleep either",
        (StayAwakeLevel::Sleep, _) => "keep the screen on too",
        (StayAwakeLevel::Screen, _) => "turn stay awake off",
    };
    lines.push(format!("Click: {next} \u{b7} Right-click: times and more"));
    lines.join("\n")
}

/// A row that only says something.
fn note(label: impl Into<String>, toggle: MenuToggle) -> MenuNode {
    MenuNode {
        enabled: false,
        ..own_row(0, label, toggle)
    }
}

fn separator() -> MenuNode {
    MenuNode {
        separator: true,
        ..note("", MenuToggle::None)
    }
}

/// The menu for `status`, opened at logical `anchor_x`. `serial` is new for every opening.
#[must_use]
pub fn menu(
    status: &AwakeStatus,
    hide: bool,
    boot_secs: u64,
    anchor_x: i32,
    serial: u64,
) -> MenuSnapshot {
    let radio = MenuToggle::Radio;
    let level = status.level;
    let mut rows = Vec::new();
    if icon(Some(status)) == AwakeIcon::Refused {
        rows.push(note("The system refused to block sleep", MenuToggle::None));
    }
    if let Some(app) = keeper(status, hide) {
        rows.push(note(format!("Kept awake by {app}"), MenuToggle::None));
    }
    if !rows.is_empty() {
        rows.push(separator());
    }
    for (id, words, of) in [
        (OFF, "Off: lock and sleep as usual", StayAwakeLevel::Off),
        (NO_LOCK, "Don't lock when idle", StayAwakeLevel::Idle),
        (NO_SLEEP, "Don't lock or sleep", StayAwakeLevel::Sleep),
        (SCREEN_ON, "Keep the screen on too", StayAwakeLevel::Screen),
    ] {
        rows.push(own_row(id, words, radio(level == of)));
    }
    rows.push(separator());
    let left = time_left(status, boot_secs);
    let no_end = level != StayAwakeLevel::Off && left.is_none();
    rows.extend(left.map(|left| note(left, radio(true))));
    rows.extend(TIMES.map(|(id, words, _)| own_row(id, words, radio(false))));
    rows.push(own_row(NO_END, "Until I turn it off", radio(no_end)));
    rows.push(separator());
    rows.push(own_row(SCREEN_OFF, "Screen off now", MenuToggle::None));
    rows.push(own_row(LOCK, "Lock now", MenuToggle::None));
    own_menu(MENU_KEY, rows, anchor_x, serial)
}

/// What the menu row `id` asks for; `None` for a row that only says something.
#[must_use]
pub fn menu_command(id: i32, status: &AwakeStatus, boot_secs: u64) -> Option<AwakeCommand> {
    // A time alone means the gentler level.
    let on = match status.level {
        StayAwakeLevel::Off | StayAwakeLevel::Idle => StayAwakeLevel::Idle,
        level @ (StayAwakeLevel::Sleep | StayAwakeLevel::Screen) => level,
    };
    Some(match id {
        OFF => AwakeCommand::Set(StayAwakeLevel::Off),
        NO_LOCK => keep_end(StayAwakeLevel::Idle, status),
        NO_SLEEP => keep_end(StayAwakeLevel::Sleep, status),
        SCREEN_ON => keep_end(StayAwakeLevel::Screen, status),
        NO_END => AwakeCommand::Set(on),
        SCREEN_OFF => AwakeCommand::Blank,
        LOCK => AwakeCommand::Lock,
        _ => {
            let (_, _, secs) = TIMES.into_iter().find(|(row, ..)| *row == id)?;
            AwakeCommand::Until(on, boot_secs.saturating_add(secs))
        }
    })
}

#[cfg(test)]
mod tests;
