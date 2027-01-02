//! The bar's mark for the night light: what it shows, what it says and what a click asks for.
//! Pure tables; `layer_shell.rs` does the clicking and drawing.
//!
//! The compositor owns the state ([`trellis_proto::night_light`]) and reports it in a file, and the
//! mark shows only that. It is always there, like the cup beside it, and above all when the night light
//! is off although it is night: somebody who switched it off for a film should not find out in bed.
//!
//! # Research (Rule #0), from known behaviour; no source was read
//! - **KDE Plasma**'s Night Light applet: a mark in the bar with a
//!   look of its own for "on", "waiting for the evening" and "suspended"; a middle click suspends it,
//!   and the tooltip says what it does now.
//! - **GNOME**'s quick setting and **waybar**'s `custom` recipes for wlsunset: one click switches.
//!   Here it is the left click, as on everything in this bar.

use egui::Color32;
use trellis_proto::night_light::{
    MAX_STATUS_BYTES, NEUTRAL_KELVIN, NightCommand, NightMeans, NightMode, NightStatus,
};

use crate::theme::ResolvedTheme;

/// What the mark shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NightMark {
    /// The screen is warm: a filled moon.
    Warm,
    /// It will be, from the evening on: a hollow moon.
    Waiting,
    /// Switched off until the morning: a moon struck through, in the colour of what is on.
    Paused,
    /// Not in use: a quiet moon struck through.
    Off,
}

impl NightMark {
    /// The mark for `status`; `None` if the compositor has no screen to colour.
    #[must_use]
    pub fn of(status: &NightStatus) -> Option<Self> {
        if status.means == NightMeans::None {
            return None;
        }
        Some(match status.mode {
            NightMode::Off => Self::Off,
            NightMode::Paused => Self::Paused,
            NightMode::Warm => Self::Warm,
            // The morning's change goes on after sunrise.
            NightMode::Schedule if status.night || status.kelvin < NEUTRAL_KELVIN => Self::Warm,
            NightMode::Schedule => Self::Waiting,
        })
    }

    /// The mark for the status file at `path`; `None` if there is none that can be read.
    #[must_use]
    pub fn from_file(path: &std::path::Path) -> Option<Self> {
        use std::io::Read as _;
        let file = std::fs::File::open(path).ok()?;
        let mut text = String::new();
        file.take(MAX_STATUS_BYTES.saturating_add(1))
            .read_to_string(&mut text)
            .ok()?;
        Self::of(&NightStatus::from_json(&text).ok()?)
    }

    /// The colour of the mark, or of its label.
    #[must_use]
    pub const fn color(self, theme: &ResolvedTheme) -> Color32 {
        match self {
            Self::Warm | Self::Paused => theme.accent,
            Self::Waiting | Self::Off => theme.muted,
        }
    }

    /// The bar's words, for the styles with text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Warm => "Night light: on",
            Self::Waiting => "Night light: waiting",
            Self::Paused => "Night light: paused",
            Self::Off => "Night light: off",
        }
    }

    /// What a click asks for. By day it shows the night's colour: otherwise nothing would happen.
    #[must_use]
    pub const fn click(self) -> NightCommand {
        match self {
            Self::Warm => NightCommand::Off,
            Self::Waiting => NightCommand::Warm,
            Self::Paused | Self::Off => NightCommand::On,
        }
    }

    /// What it does now and what a click does, one line each.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Warm => "Night light is on: the screen is warmer\nClick: normal colours for now",
            Self::Waiting => "Night light starts at sunset\nClick: warm until the morning",
            Self::Paused => "Night light is paused until the morning\nClick: on again",
            Self::Off => "Night light is off\nClick: warm from sunset to sunrise",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(mode: NightMode, night: bool, kelvin: u16) -> NightStatus {
        NightStatus {
            mode,
            night,
            kelvin,
            means: NightMeans::Gamma,
            ..NightStatus::default()
        }
    }

    #[test]
    fn the_mark_says_what_the_screen_does() {
        for (mode, night, kelvin, mark) in [
            (NightMode::Off, true, NEUTRAL_KELVIN, NightMark::Off),
            (
                NightMode::Schedule,
                false,
                NEUTRAL_KELVIN,
                NightMark::Waiting,
            ),
            (NightMode::Schedule, true, NEUTRAL_KELVIN, NightMark::Warm),
            (NightMode::Schedule, false, 5000, NightMark::Warm),
            (NightMode::Warm, false, 4500, NightMark::Warm),
            (NightMode::Paused, true, NEUTRAL_KELVIN, NightMark::Paused),
        ] {
            let status = status(mode, night, kelvin);
            assert_eq!(NightMark::of(&status), Some(mark), "{status:?}");
        }
        assert_eq!(NightMark::of(&NightStatus::default()), None, "no screen");
    }

    #[test]
    fn a_click_always_changes_the_mode() {
        for mode in [
            NightMode::Off,
            NightMode::Schedule,
            NightMode::Paused,
            NightMode::Warm,
        ] {
            for night in [false, true] {
                let mark = NightMark::of(&status(mode, night, NEUTRAL_KELVIN));
                let after = mark.map(|mark| mark.click().apply(mode));
                assert!(after.is_some_and(|after| after != mode), "{mode:?}");
            }
        }
    }
}
