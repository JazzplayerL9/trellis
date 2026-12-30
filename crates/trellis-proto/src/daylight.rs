//! Day or night? The sun's position, or fixed times, for the `*_night` keys of `[theme]`.
//!
//! Everything is a function of the time: nothing is remembered and nothing is announced. The
//! compositor, the bar, the chat panel and the lock screen each ask [`ThemeConfig::light_now`]
//! or [`at`] and get the same answer. A resume from suspend, a changed clock or a changed time
//! zone needs no special handling: the next question is simply answered for the new time and
//! place.
//!
//! The place is, in order: `latitude`/`longitude` from the config, or the coordinates of the
//! system time zone's city ([`crate::zone_place`]). Without either (a machine set to UTC) the
//! day runs from [`DEFAULT_DAY_STARTS`] to [`DEFAULT_NIGHT_STARTS`], local time. Nothing here
//! uses the network or a location service.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-23
//! - **US Naval Observatory**, "Computing Approximate Solar Coordinates"
//!   (`aa.usno.navy.mil/faq/sun_approx`, public domain): the sun's declination and the equation
//!   of time below, good to about an arc minute.
//! - **NOAA Global Monitoring Laboratory**, "General Solar Position Calculations"
//!   (`gml.noaa.gov/grad/solcalc/solareqns.PDF`, public domain): the zenith angle from
//!   latitude, declination and hour angle, and 90.833 degrees as the zenith at sunrise and
//!   sunset (refraction and the size of the sun's disk). Its shorter series for the sun's
//!   position is not used: it is a third of a degree off in August, four minutes in Iceland.
//!   Trellis asks where the sun *is* instead of solving for the time it rises, so a polar day
//!   or night, where that equation has no solution, is nothing special.
//! - **US Naval Observatory**, rise and set times (`aa.usno.navy.mil`): the reference values in
//!   the tests.

use std::borrow::Cow;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Local, NaiveTime, TimeDelta, TimeZone, Timelike as _, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::ThemeConfig;
use crate::error::ProtoError;
use crate::zone_place;

/// How long the change between day and night takes, seconds. It starts at sunrise or sunset.
pub const CHANGE_SECS: u16 = 60;
/// Start of the day without a place or configured times.
pub const DEFAULT_DAY_STARTS: NaiveTime = hour(7);
/// Start of the night without a place or configured times.
pub const DEFAULT_NIGHT_STARTS: NaiveTime = hour(19);

const fn hour(h: u32) -> NaiveTime {
    match NaiveTime::from_hms_opt(h, 0, 0) {
        Some(time) => time,
        None => NaiveTime::MIN,
    }
}

/// `[theme.daylight]`: where or when the `*_night` keys of `[theme]` take over. Leave it out to
/// use sunrise and sunset at the time zone's city.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DaylightConfig {
    /// Your latitude in degrees, north positive (`-90..=90`). Set together with `longitude`
    /// for the sunrise and sunset where you are instead of at the time zone's city.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    /// Your longitude in degrees, east positive (`-180..=180`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    /// Local time the day starts, `"HH:MM"`. Set together with `night_starts` to ignore the
    /// sun; not together with a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day_starts: Option<String>,
    /// Local time the night starts, `"HH:MM"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub night_starts: Option<String>,
}

/// `true` for the default `[theme.daylight]`, which is not written out.
pub(crate) fn is_default(config: &DaylightConfig) -> bool {
    *config == DaylightConfig::default()
}

fn invalid(field: &str, reason: impl Into<String>) -> ProtoError {
    ProtoError::Validation {
        field: format!("theme.daylight.{field}"),
        reason: reason.into(),
    }
}

fn clock_time(field: &str, text: &str) -> Result<NaiveTime, ProtoError> {
    NaiveTime::parse_from_str(text, "%H:%M")
        .map_err(|_| invalid(field, format!("`{text}` is not a time like \"07:30\"")))
}

impl DaylightConfig {
    /// The configured place or times, if any.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] for half a pair, both pairs, a coordinate out of
    /// range, something that is not `HH:MM`, or two equal times.
    pub fn schedule(&self) -> Result<Option<Schedule>, ProtoError> {
        let place = match (self.latitude, self.longitude) {
            (Some(latitude), Some(longitude)) => Some(Place::new(latitude, longitude)?),
            (None, None) => None,
            (Some(_), None) => return Err(invalid("longitude", "is needed with latitude")),
            (None, Some(_)) => return Err(invalid("latitude", "is needed with longitude")),
        };
        let times = match (&self.day_starts, &self.night_starts) {
            (Some(day), Some(night)) => Some((
                clock_time("day_starts", day)?,
                clock_time("night_starts", night)?,
            )),
            (None, None) => None,
            (Some(_), None) => return Err(invalid("night_starts", "is needed with day_starts")),
            (None, Some(_)) => return Err(invalid("day_starts", "is needed with night_starts")),
        };
        match (place, times) {
            (Some(_), Some(_)) => Err(invalid("day_starts", "cannot be used with a place")),
            (Some(place), None) => Ok(Some(Schedule::Sun(place))),
            (None, Some((day, night))) if day == night => {
                Err(invalid("night_starts", "must differ from day_starts"))
            }
            (None, Some((day, night))) => Ok(Some(Schedule::Times { day, night })),
            (None, None) => Ok(None),
        }
    }
}

/// A point on Earth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    latitude: f64,
    longitude: f64,
}

impl Place {
    /// `latitude` north and `longitude` east positive, in degrees.
    ///
    /// # Errors
    /// Returns [`ProtoError::Validation`] if either is not finite or out of range.
    pub fn new(latitude: f64, longitude: f64) -> Result<Self, ProtoError> {
        for (field, value, most) in [
            ("latitude", latitude, 90.0),
            ("longitude", longitude, 180.0),
        ] {
            if !value.is_finite() || value.abs() > most {
                let reason = format!("{value} must be within -{most}..={most}");
                return Err(invalid(field, reason));
            }
        }
        Ok(Self {
            latitude,
            longitude,
        })
    }

    /// Whether the sun is up at `at`: its zenith angle is at most 90.833 degrees.
    #[must_use]
    pub fn sun_is_up(&self, at: DateTime<Utc>) -> bool {
        // Days since 2000-01-01 12:00 UTC, where the almanac's formulas start.
        let seconds = at
            .signed_duration_since(DateTime::UNIX_EPOCH)
            .as_seconds_f64();
        let days = (seconds - 946_728_000.0) / 86_400.0;
        let anomaly = 0.985_600_28f64.mul_add(days, 357.529).to_radians();
        let mean_longitude = 0.985_647_36f64.mul_add(days, 280.459);
        let center = 1.915f64.mul_add(anomaly.sin(), 0.020 * (2.0 * anomaly).sin());
        let longitude = (mean_longitude + center).to_radians();
        let tilt = (-0.000_000_36f64).mul_add(days, 23.439).to_radians();
        let declination = (tilt.sin() * longitude.sin()).asin();
        let ascension = (tilt.cos() * longitude.sin()).atan2(longitude.cos());
        // Sundial time minus clock time, as an angle. Whole turns do not matter to a cosine.
        let equation_of_time = mean_longitude - ascension.to_degrees();
        let clock = f64::from(at.num_seconds_from_midnight()) / 240.0 - 180.0;
        let hour_angle = (clock + self.longitude + equation_of_time).to_radians();
        let latitude = self.latitude.to_radians();
        let cos_zenith = latitude.sin().mul_add(
            declination.sin(),
            latitude.cos() * declination.cos() * hour_angle.cos(),
        );
        cos_zenith >= 90.833f64.to_radians().cos()
    }
}

/// What decides between day and night.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Schedule {
    /// The sun at a place.
    Sun(Place),
    /// Local times of day.
    Times {
        /// When the day starts.
        day: NaiveTime,
        /// When the night starts.
        night: NaiveTime,
    },
}

impl Schedule {
    fn is_night<Z: TimeZone>(&self, at: DateTime<Utc>, zone: &Z) -> bool {
        match self {
            Self::Sun(place) => !place.sun_is_up(at),
            Self::Times { day, night } => {
                let time = at.with_timezone(zone).time();
                if day < night {
                    time < *day || time >= *night
                } else {
                    time < *day && time >= *night
                }
            }
        }
    }

    /// Day or night at `at`, and how long ago that began if it began within `window` (`None`:
    /// longer ago). The moment is found to within a 16000th of `window`. `zone` is what local
    /// times are in.
    ///
    /// This is the one clock: the minute-long change of the `*_night` keys ([`Self::at`]) and
    /// the slow change of the night light ([`crate::night_light`]) both ask it.
    #[must_use]
    pub fn since_change<Z: TimeZone>(
        &self,
        at: DateTime<Utc>,
        zone: &Z,
        window: TimeDelta,
    ) -> Phase {
        let night = self.is_night(at, zone);
        let mut before = window;
        let long_ago = at.checked_sub_signed(before);
        if long_ago.is_none_or(|t| self.is_night(t, zone) == night) {
            return Phase { night, since: None };
        }
        // Changed within the window: halve the interval until the moment is known.
        let mut since = TimeDelta::zero();
        for _ in 0..14 {
            let middle = (before + since) / 2;
            let changed = at
                .checked_sub_signed(middle)
                .is_some_and(|t| self.is_night(t, zone) == night);
            if changed {
                since = middle;
            } else {
                before = middle;
            }
        }
        Phase {
            night,
            since: Some(since),
        }
    }

    /// Day or night at `at`, and how far the change to it has come. `zone` is what local times
    /// are in.
    #[must_use]
    pub fn at<Z: TimeZone>(&self, at: DateTime<Utc>, zone: &Z) -> Daylight {
        let window = TimeDelta::seconds(i64::from(CHANGE_SECS));
        let phase = self.since_change(at, zone, window);
        let Some(since) = phase.since else {
            return Daylight {
                night: phase.night,
                progress: 1.0,
            };
        };
        let millis = u16::try_from(since.num_milliseconds()).unwrap_or(u16::MAX);
        Daylight {
            night: phase.night,
            progress: (f32::from(millis) / (f32::from(CHANGE_SECS) * 1000.0)).min(0.999),
        }
    }
}

/// Day or night, and how long it has been that if not for long ([`Schedule::since_change`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase {
    /// `true` from sunset to sunrise.
    pub night: bool,
    /// Time since the last sunrise or sunset, if that was within the window asked about.
    pub since: Option<TimeDelta>,
}

/// Day or night, and how far the change to it has come.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Daylight {
    night: bool,
    progress: f32,
}

impl Daylight {
    /// Day, for some time already.
    pub const DAY: Self = Self {
        night: false,
        progress: 1.0,
    };

    /// `true` from sunset to sunrise.
    #[must_use]
    pub const fn is_night(self) -> bool {
        self.night
    }

    /// `0..1` during the [`CHANGE_SECS`] after sunrise or sunset, otherwise `1`.
    #[must_use]
    pub const fn progress(self) -> f32 {
        self.progress
    }

    /// Whether to use the night's colors, which switch halfway through the change.
    #[must_use]
    pub fn night_colors(self) -> bool {
        self.night == (self.progress >= 0.5)
    }
}

/// The time zone's city, looked up again only when the zone changes.
static ZONE: Mutex<Option<(Option<String>, Option<Place>)>> = Mutex::new(None);

fn zone_city() -> Option<Place> {
    let name = zone_place::current_zone();
    let mut known = ZONE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((zone, place)) = known.as_ref()
        && *zone == name
    {
        return *place;
    }
    let place = name.as_deref().and_then(zone_place::installed_place);
    *known = Some((name, place));
    drop(known);
    place
}

/// The schedule `config` asks for on this machine. See the module docs for the order.
#[must_use]
pub fn schedule(config: &DaylightConfig) -> Schedule {
    config.schedule().ok().flatten().unwrap_or_else(|| {
        zone_city().map_or(
            Schedule::Times {
                day: DEFAULT_DAY_STARTS,
                night: DEFAULT_NIGHT_STARTS,
            },
            Schedule::Sun,
        )
    })
}

/// Day or night at `at` on this machine.
#[must_use]
pub fn at(config: &DaylightConfig, at: DateTime<Utc>) -> Daylight {
    schedule(config).at(at, &Local)
}

/// Day or night at `at` on this machine, and since when if that is within `window`.
#[must_use]
pub fn phase(config: &DaylightConfig, at: DateTime<Utc>, window: TimeDelta) -> Phase {
    schedule(config).since_change(at, &Local, window)
}

impl ThemeConfig {
    /// `true` if anything in this theme is different at night.
    #[must_use]
    pub const fn follows_daylight(&self) -> bool {
        self.wallpaper_night.is_some()
            || self.accent_night.is_some()
            || self.border_focused_night.is_some()
    }

    /// This theme with the `*_night` keys in effect.
    #[must_use]
    pub fn at_night(&self) -> Self {
        let mut theme = self.clone();
        if let Some(accent) = &self.accent_night {
            theme.accent.clone_from(accent);
        }
        if let Some(border) = &self.border_focused_night {
            theme.border_focused.clone_from(border);
            // The day's gradient would end in the day's color.
            theme.border_focused_end = None;
        }
        if self.wallpaper_night.is_some() {
            theme.wallpaper.clone_from(&self.wallpaper_night);
        }
        theme
    }

    /// This theme as it is under `light`.
    #[must_use]
    pub fn under(&self, light: Daylight) -> Cow<'_, Self> {
        if light.night_colors() && self.follows_daylight() {
            Cow::Owned(self.at_night())
        } else {
            Cow::Borrowed(self)
        }
    }

    /// Day or night now, as far as this theme is concerned: always day if nothing changes.
    #[must_use]
    pub fn light_now(&self) -> Daylight {
        if self.follows_daylight() {
            at(&self.daylight, Utc::now())
        } else {
            Daylight::DAY
        }
    }

    /// This theme as it is now.
    #[must_use]
    pub fn now(&self) -> Cow<'_, Self> {
        self.under(self.light_now())
    }
}

#[cfg(test)]
mod tests;
