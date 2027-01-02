//! Night light: the screen gets warmer after sunset and cooler again after sunrise.
//!
//! This module is the arithmetic and the vocabulary, with no I/O: the `[night_light]` config,
//! what a colour temperature does to red, green and blue ([`channel_factors`]), the ramp a
//! display's gamma table is filled with ([`gamma_ramp`]), the course of the temperature over an
//! evening ([`target_kelvin`]), the short fade that hides every sudden change ([`approach`]),
//! and the words of the `trellis-night` command ([`NightCommand`], [`NightStatus`]). The
//! compositor asks these functions and sets the display (`trellis_comp::night_light`).
//!
//! # One clock
//! Day and night come from [`crate::daylight`], the clock of the `*_night` wallpaper and
//! colours: the same `[theme.daylight]` place or times, the same answer. The night light only
//! asks it a longer question, "since when?" ([`crate::daylight::Schedule::since_change`]).
//! Nothing here keeps time: the temperature is a function of the moment, so a resume from
//! suspend, a changed clock or a changed time zone needs no special handling.
//!
//! # The course
//! At sunset the temperature starts to fall from [`NEUTRAL_KELVIN`] and reaches
//! `temperature` after `transition_minutes`; at sunrise it starts to rise and is neutral
//! again after the same time. Kelvin are interpolated, not channel factors, as in `KWin`.
//!
//! # No jumps
//! What is shown never jumps: it follows the wanted temperature at no more than
//! [`FADE_KELVIN_PER_SEC`]. That covers a changed setting, `trellis-night off`, a laptop
//! opened long after sunset, and a night shorter than the transition, all with one rule. The
//! slow course is far below that speed (4800 K in one minute is 80 K/s), so it is not touched.
//!
//! # Limits
//! `temperature` is from [`MIN_KELVIN`] to [`NEUTRAL_KELVIN`]. Red is never reduced
//! ([`channel_factors`] returns 1 for it over the whole range), so no setting can make the
//! screen black; at the lowest value blue is gone and green is at half, which still reads.
//! Colder than neutral is not offered: that is calibration, not a night light.
//!
//! # Research (Rule #0 and #5; see `ATTRIBUTION.md`), read 2026-12-30
//! - **wlsunset** (`color.c`, `calc_whitepoint`, MIT, Kenny Levinsen): the white point of a
//!   temperature as chromaticity on the daylight locus (CIE illuminant D) above 4000 K, on the
//!   Planckian locus below 2500 K and a cosine blend of the two between, turned into sRGB
//!   factors and scaled so the largest is 1. [`channel_factors`] is a port of that function
//!   for our range. Its table is `value * factor` on a linear ramp, as is [`gamma_ramp`].
//! - **`KWin`** (`src/plugins/nightlight/nightlightmanager.cpp`, GPL-2.0-or-later, behaviour
//!   only): day 6500 K, night 4500 K by default, 30 minutes of transition, the evening change
//!   starting at sunset; temperature interpolated linearly over the transition; a "quick
//!   adjust" of 2 s whenever the target moves for another reason (settings, inhibit, preview);
//!   updates in steps of 50 K. Its inhibit ("pause") and its D-Bus preview are where
//!   [`NightCommand::Pause`] and [`NightCommand::Warm`] come from. Trellis takes its defaults
//!   and its two speeds.
//! - **GNOME** (`gnome-settings-daemon`, `plugins/color/gsd-night-light.c`,
//!   GPL-2.0-or-later, behaviour only): `disabled-until-tomorrow`, which ends by itself at the
//!   next morning; every change smoothed over 5 s; the settings offer 1700 K to 4700 K. The
//!   lower limit and "paused until the morning" follow it, and since 2026-12-31 so does `off`
//!   (`KWin` stays suspended until it is resumed, which is forgotten easily).
//! - **hyprsunset** (`src/Hyprsunset.cpp`, BSD-3-Clause, behaviour only): a 3x3 matrix sent to
//!   the compositor (`hyprland-ctm-control-v1`), 1000 K to 20000 K, an `identity` switch; no
//!   fade of its own (Hyprland animates the matrix).
//! - **niri** and **sway** have no night light; they carry `wlr-gamma-control` for tools such
//!   as wlsunset. How they set the display is in `trellis_comp::night_light`.
//!
//! No code was copied from the GPL projects.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::TimeDelta;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::daylight::Phase;
use crate::error::ProtoError;

/// The temperature at which nothing is changed (D65, what displays and content assume).
pub const NEUTRAL_KELVIN: u16 = 6500;
/// The warmest `temperature` allowed. Below it the approximations end and reading gets hard.
pub const MIN_KELVIN: u16 = 1700;
/// `temperature` if none is set (`KWin`'s default).
pub const DEFAULT_KELVIN: u16 = 4500;
/// The shortest `transition_minutes`.
pub const MIN_TRANSITION_MINUTES: u16 = 1;
/// The longest `transition_minutes`.
pub const MAX_TRANSITION_MINUTES: u16 = 180;
/// `transition_minutes` if none is set (`KWin`'s default).
pub const DEFAULT_TRANSITION_MINUTES: u16 = 30;
/// The fastest the shown temperature moves, in kelvin per second: 2000 K in two seconds.
pub const FADE_KELVIN_PER_SEC: f32 = 1000.0;
/// The display is set again when the temperature has moved this far, not for less.
pub const STEP_KELVIN: u16 = 25;
/// A pause or a forced warm screen older than this many hours has missed its morning (the
/// machine slept through it) and ends.
pub const OVERRIDE_MAX_AGE_HOURS: i64 = 36;
/// Longest accepted trigger file, in bytes.
pub const MAX_TRIGGER_BYTES: u64 = 32;
/// Longest accepted status file, in bytes.
pub const MAX_STATUS_BYTES: u64 = 4096;

/// The name of the status file ([`status_path`]).
pub const STATUS_FILE: &str = "night.json";

/// `[night_light]`: a warmer screen from sunset to sunrise. Off unless `enabled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NightLightConfig {
    /// Warm the screen at night. Day and night are those of `[theme.daylight]`.
    pub enabled: bool,
    /// Colour temperature at night in kelvin (`1700..=6500`; lower is warmer, `6500` changes
    /// nothing).
    pub temperature: u16,
    /// Minutes the change takes after sunset and after sunrise (`1..=180`).
    pub transition_minutes: u16,
}

impl Default for NightLightConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            temperature: DEFAULT_KELVIN,
            transition_minutes: DEFAULT_TRANSITION_MINUTES,
        }
    }
}

impl NightLightConfig {
    /// Checks the ranges.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] naming the key that is out of range.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if !(MIN_KELVIN..=NEUTRAL_KELVIN).contains(&self.temperature) {
            return Err(ProtoError::Validation {
                field: "night_light.temperature".to_owned(),
                reason: format!(
                    "{} K must be within {MIN_KELVIN}..={NEUTRAL_KELVIN}",
                    self.temperature
                ),
            });
        }
        if !(MIN_TRANSITION_MINUTES..=MAX_TRANSITION_MINUTES).contains(&self.transition_minutes) {
            return Err(ProtoError::Validation {
                field: "night_light.transition_minutes".to_owned(),
                reason: format!(
                    "{} must be within {MIN_TRANSITION_MINUTES}..={MAX_TRANSITION_MINUTES}",
                    self.transition_minutes
                ),
            });
        }
        Ok(())
    }

    /// How far back the clock must be asked for [`target_kelvin`] to know the whole course.
    #[must_use]
    pub fn window(&self) -> TimeDelta {
        TimeDelta::minutes(i64::from(
            self.transition_minutes
                .clamp(MIN_TRANSITION_MINUTES, MAX_TRANSITION_MINUTES),
        ))
    }
}

/// What the night light is doing, apart from the time of day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NightMode {
    /// Neutral, day and night.
    #[default]
    Off,
    /// Warm at night, following the clock.
    Schedule,
    /// Neutral until the morning after the next sunrise, then as before.
    Paused,
    /// Warm now, whatever the time, until the next sunrise; then as before.
    Warm,
}

impl NightMode {
    /// The mode the config asks for, before any command.
    #[must_use]
    pub const fn from_config(enabled: bool) -> Self {
        if enabled { Self::Schedule } else { Self::Off }
    }

    /// The word for this mode in the status.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Schedule => "on",
            Self::Paused => "paused",
            Self::Warm => "warm",
        }
    }

    /// Whether this mode ends by itself at sunrise.
    #[must_use]
    pub const fn ends_in_the_morning(self) -> bool {
        matches!(self, Self::Paused | Self::Warm)
    }

    /// Whether this mode is over. `dawned`: a sunrise has been seen since the mode was chosen.
    /// Then [`Self::Warm`] is over at once, so that the morning cools the screen slowly from
    /// there, and [`Self::Paused`] once the morning's change is over (or the next night has
    /// begun), so that the screen does not turn warm at sunrise only to cool again. Both are
    /// also over when older than [`OVERRIDE_MAX_AGE_HOURS`] (`age`; a clock set back counts as
    /// young): the machine slept through the morning. The other modes never end.
    #[must_use]
    pub fn is_over(self, dawned: bool, phase: Phase, age: TimeDelta) -> bool {
        let over = match self {
            Self::Off | Self::Schedule => return false,
            Self::Warm => dawned,
            Self::Paused => dawned && (phase.night || phase.since.is_none()),
        };
        over || age > TimeDelta::hours(OVERRIDE_MAX_AGE_HOURS)
    }

    /// What comes after this mode when `cmd` puts another in its place for a while: itself,
    /// or for a mode that ends in the morning what was to come after that (`resumes`).
    #[must_use]
    pub const fn or_what_it_resumes(self, resumes: Self) -> Self {
        if self.ends_in_the_morning() {
            resumes
        } else {
            self
        }
    }
}

/// What `trellis-night` and the shortcut ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightCommand {
    /// Follow the clock ([`NightMode::Schedule`]), also if the config has it off.
    On,
    /// Neutral ([`NightMode::Off`]). While the setting has the night light on, the compositor
    /// makes this a pause until the morning, so that nobody loses it for good by one key.
    Off,
    /// Neutral until the next morning ([`NightMode::Paused`]).
    Pause,
    /// Warm now until the next sunrise ([`NightMode::Warm`]); for trying a temperature by day.
    Warm,
    /// [`Self::Off`] if the night light is on or forced warm, otherwise [`Self::On`].
    Toggle,
}

impl NightCommand {
    /// Every command, for help texts and tests.
    pub const ALL: [Self; 5] = [Self::On, Self::Off, Self::Pause, Self::Warm, Self::Toggle];

    /// Parses a trigger word, ignoring surrounding whitespace.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|cmd| cmd.as_str() == word.trim())
    }

    /// The trigger word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Pause => "pause",
            Self::Warm => "warm",
            Self::Toggle => "toggle",
        }
    }

    /// The mode after this command in `current`.
    #[must_use]
    pub const fn apply(self, current: NightMode) -> NightMode {
        match self {
            Self::On => NightMode::Schedule,
            Self::Off => NightMode::Off,
            Self::Pause => NightMode::Paused,
            Self::Warm => NightMode::Warm,
            Self::Toggle => match current {
                NightMode::Schedule | NightMode::Warm => NightMode::Off,
                NightMode::Off | NightMode::Paused => NightMode::Schedule,
            },
        }
    }
}

/// How far a change that began `since` ago has come (`0..=1`; `None`: long ago, so 1).
#[must_use]
pub fn course(since: Option<TimeDelta>, transition_minutes: u16) -> f32 {
    let Some(since) = since else {
        return 1.0;
    };
    let whole = f64::from(transition_minutes.max(1)) * 60.0;
    #[allow(clippy::cast_possible_truncation)] // A fraction within 0..=1.
    let done = (since.as_seconds_f64() / whole).clamp(0.0, 1.0) as f32;
    if done.is_finite() { done } else { 1.0 }
}

/// The temperature wanted at this moment, in kelvin, before the fade ([`approach`]).
#[must_use]
pub fn target_kelvin(mode: NightMode, config: &NightLightConfig, phase: Phase) -> f32 {
    let day = f32::from(NEUTRAL_KELVIN);
    let night = f32::from(config.temperature.clamp(MIN_KELVIN, NEUTRAL_KELVIN));
    match mode {
        NightMode::Off | NightMode::Paused => day,
        NightMode::Warm => night,
        NightMode::Schedule => {
            let done = course(phase.since, config.transition_minutes);
            let (from, to) = if phase.night {
                (day, night)
            } else {
                (night, day)
            };
            (to - from).mul_add(done, from)
        }
    }
}

/// `shown` moved towards `target` for `elapsed`, at no more than [`FADE_KELVIN_PER_SEC`].
/// Returns `target` itself once it is reached, or if `shown` is not a number.
#[must_use]
pub fn approach(shown: f32, target: f32, elapsed: Duration) -> f32 {
    let step = FADE_KELVIN_PER_SEC * elapsed.as_secs_f32();
    let gap = target - shown;
    if !gap.is_finite() || gap.abs() <= step {
        target
    } else {
        shown + step.copysign(gap)
    }
}

/// `kelvin` as a whole number within the limits; neutral if it is not a number.
#[must_use]
pub fn whole_kelvin(kelvin: f32) -> u16 {
    if !kelvin.is_finite() {
        return NEUTRAL_KELVIN;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Clamped first.
    let kelvin = kelvin
        .round()
        .clamp(f32::from(MIN_KELVIN), f32::from(NEUTRAL_KELVIN)) as u16;
    kelvin
}

/// The temperature to set the display to when `shown` is wanted.
///
/// It is the nearest multiple of [`STEP_KELVIN`], so that the slow course does not set the
/// display for every kelvin. The two ends, neutral and `night_kelvin`, are themselves,
/// whatever the grid.
#[must_use]
pub fn stepped(shown: f32, night_kelvin: u16) -> u16 {
    for end in [NEUTRAL_KELVIN, night_kelvin] {
        if (shown - f32::from(end)).abs() < 0.5 {
            return whole_kelvin(f32::from(end));
        }
    }
    let step = f32::from(STEP_KELVIN);
    whole_kelvin((shown / step).round() * step)
}

/// `c0 + c1/t + c2/t^2 + c3/t^3`.
const fn inverse_cubic(kelvin: f64, [c0, c1, c2, c3]: [f64; 4]) -> f64 {
    let inverse = kelvin.recip();
    c3.mul_add(inverse, c2)
        .mul_add(inverse, c1)
        .mul_add(inverse, c0)
}

/// Chromaticity of CIE illuminant D (daylight) at `kelvin`; the series for 2500 K to 7000 K.
const fn daylight_locus(kelvin: f64) -> (f64, f64) {
    let x = inverse_cubic(kelvin, [0.244_063, 0.099_11e3, 2.967_8e6, -4.607_0e9]);
    let y = (-3.0f64).mul_add(x, 2.870).mul_add(x, -0.275);
    (x, y)
}

/// Chromaticity of a black body at `kelvin`; the series for 1667 K to 4000 K.
fn planckian_locus(kelvin: f64) -> (f64, f64) {
    let x = inverse_cubic(
        kelvin,
        [0.179_910, 0.877_695_6e3, -0.234_358_9e6, -0.266_123_9e9],
    );
    let [cubic, square, linear, constant]: [f64; 4] = if kelvin <= 2222.0 {
        [-1.106_481_4, -1.348_110_20, 2.185_558_32, -0.202_196_83]
    } else {
        [-0.954_947_6, -1.374_185_93, 2.091_370_15, -0.167_488_67]
    };
    let y = cubic
        .mul_add(x, square)
        .mul_add(x, linear)
        .mul_add(x, constant);
    (x, y)
}

/// What a white of `kelvin` multiplies red, green and blue by, each `0..=1`, the largest 1.
///
/// The value is clamped to [`MIN_KELVIN`] and [`NEUTRAL_KELVIN`]; neutral is exactly
/// `[1, 1, 1]`. Above 4000 K the white lies on the daylight locus, below 2500 K on the
/// Planckian locus, between the two are blended, as a dim warm lamp and a bright cold sky
/// are what eyes expect (wlsunset's `calc_whitepoint`, MIT). The factors apply to encoded
/// values, as a gamma table does.
#[must_use]
pub fn channel_factors(kelvin: u16) -> [f64; 3] {
    let kelvin = kelvin.clamp(MIN_KELVIN, NEUTRAL_KELVIN);
    if kelvin == NEUTRAL_KELVIN {
        return [1.0; 3];
    }
    let t = f64::from(kelvin);
    let (x, y) = if t >= 4000.0 {
        daylight_locus(t)
    } else if t >= 2500.0 {
        let (day_x, day_y) = daylight_locus(t);
        let (body_x, body_y) = planckian_locus(t);
        let day = f64::midpoint((std::f64::consts::PI * (4000.0 - t) / 1500.0).cos(), 1.0);
        (
            (day_x - body_x).mul_add(day, body_x),
            (day_y - body_y).mul_add(day, body_y),
        )
    } else {
        planckian_locus(t)
    };
    let z = 1.0 - x - y;
    // XYZ to linear sRGB (D65), then the display's 2.2 curve.
    let encode = |r: f64, g: f64, b: f64| {
        r.mul_add(x, g.mul_add(y, b * z))
            .clamp(0.0, 1.0)
            .powf(1.0 / 2.2)
    };
    let rgb = [
        encode(3.240_454_2, -1.537_138_5, -0.498_531_4),
        encode(-0.969_266_0, 1.876_010_8, 0.041_556_0),
        encode(0.055_643_4, -0.204_025_9, 1.057_225_2),
    ];
    let most = rgb.iter().copied().fold(0.0, f64::max);
    if most <= 0.0 {
        return [1.0; 3];
    }
    rgb.map(|channel| (channel / most).clamp(0.0, 1.0))
}

/// A gamma table of `size` entries for one channel: a straight line from 0 to `factor`
/// (`0..=1`) of full scale. `factor` 1 is the table a display starts with.
#[must_use]
pub fn gamma_ramp(size: usize, factor: f64) -> Vec<u16> {
    let factor = if factor.is_finite() {
        factor.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let top = f64::from(u16::MAX) * factor;
    let last = u32::try_from(size.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .max(1);
    (0..size)
        .map(|index| {
            let at = f64::from(u32::try_from(index).unwrap_or(u32::MAX)) / f64::from(last);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Within u16.
            let value = (top * at.min(1.0)).round() as u16;
            value
        })
        .collect()
}

/// How the screen is given its colour, as the status reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NightMeans {
    /// This compositor has no screen of its own to set (a window on another desktop, a test).
    #[default]
    None,
    /// The display's gamma table: no drawing involved.
    Gamma,
    /// A last drawing pass, because the display has no gamma table.
    Shader,
}

/// The status file the compositor writes for `trellis-night` and the bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NightStatus {
    /// What the night light is doing.
    pub mode: NightMode,
    /// What it does after a `mode` that ends in the morning.
    pub resumes: NightMode,
    /// Whether the clock says night.
    pub night: bool,
    /// The temperature the screen is set to now, kelvin.
    pub kelvin: u16,
    /// The temperature it is heading for, kelvin.
    pub target_kelvin: u16,
    /// The configured night temperature, kelvin.
    pub night_kelvin: u16,
    /// How the screen is set.
    pub means: NightMeans,
    /// The compositor that wrote this; `None` in a hand-over to the next one (a reload).
    pub compositor_pid: Option<u32>,
}

impl Default for NightStatus {
    fn default() -> Self {
        Self {
            mode: NightMode::Off,
            resumes: NightMode::Off,
            night: false,
            kelvin: NEUTRAL_KELVIN,
            target_kelvin: NEUTRAL_KELVIN,
            night_kelvin: DEFAULT_KELVIN,
            means: NightMeans::None,
            compositor_pid: None,
        }
    }
}

impl NightStatus {
    /// Serializes for the status file.
    ///
    /// # Errors
    /// Returns the `serde_json` error (not expected for this plain struct).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Parses a status file, refusing anything longer than [`MAX_STATUS_BYTES`].
    ///
    /// # Errors
    /// Returns a description of the problem if the text is too long or not valid status JSON.
    pub fn from_json(text: &str) -> Result<Self, String> {
        if u64::try_from(text.len()).map_or(true, |len| len > MAX_STATUS_BYTES) {
            return Err(format!("status is longer than {MAX_STATUS_BYTES} bytes"));
        }
        serde_json::from_str(text).map_err(|err| err.to_string())
    }

    /// The status in plain words, for `trellis-night status`.
    #[must_use]
    pub fn describe(&self) -> String {
        let what = match self.mode {
            NightMode::Off => "Night light is off.".to_owned(),
            NightMode::Schedule if self.night => {
                format!("Night light is on: it is night, {} K.", self.night_kelvin)
            }
            NightMode::Schedule => format!(
                "Night light is on: it is day; {} K after sunset.",
                self.night_kelvin
            ),
            NightMode::Paused => "Night light is paused until the next morning.".to_owned(),
            NightMode::Warm => format!(
                "Night light is held warm at {} K until the next sunrise.",
                self.night_kelvin
            ),
        };
        let now = if self.kelvin == self.target_kelvin {
            format!("The screen is at {} K", self.kelvin)
        } else {
            format!(
                "The screen is at {} K, on its way to {} K",
                self.kelvin, self.target_kelvin
            )
        };
        let means = match self.means {
            NightMeans::None => " (this compositor has no screen of its own to colour).",
            NightMeans::Gamma => " (set in the display's gamma table).",
            NightMeans::Shader => " (drawn: the display has no gamma table).",
        };
        format!("{what}\n{now}{means}\n")
    }
}

/// The trigger file `trellis-night` writes: `<runtime_dir>/trellis/night.trigger`.
#[must_use]
pub fn trigger_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("night.trigger")
}

/// The status file the compositor writes: `<runtime_dir>/trellis/night.json`.
#[must_use]
pub fn status_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join(STATUS_FILE)
}

#[cfg(test)]
mod tests;
