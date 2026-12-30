//! Sunrise and sunset against published times, polar days, fixed times and the change itself.

use chrono::FixedOffset;

use super::*;
use crate::TrellisConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn utc(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// Rise and set times from the US Naval Observatory;
/// they are rounded to the minute.
#[test]
fn the_sun_rises_and_sets_when_the_almanac_says() -> TestResult {
    let cases = [
        // place, UTC offset, date, rise, set
        ((51.48, 0.0), "+00:00", "2026-06-21", "03:43", "20:21"),
        ((51.48, 0.0), "+00:00", "2026-12-21", "08:03", "15:53"),
        ((-33.87, 151.21), "+10:00", "2026-03-20", "05:58", "18:07"),
        ((-33.87, 151.21), "+10:00", "2026-11-03", "04:53", "18:25"),
        ((35.68, 139.77), "+09:00", "2028-02-29", "06:12", "17:35"),
        ((64.15, -21.94), "+00:00", "2026-08-10", "05:03", "22:01"),
    ];
    let margin = TimeDelta::seconds(75);
    for ((latitude, longitude), offset, date, rise, set) in cases {
        let place = Place::new(latitude, longitude)?;
        let rise = utc(&format!("{date}T{rise}:00{offset}"))?;
        let set = utc(&format!("{date}T{set}:00{offset}"))?;
        let up = |at| place.sun_is_up(at);
        assert!(!up(rise - margin) && up(rise + margin), "rise {date}");
        assert!(up(set - margin) && !up(set + margin), "set {date}");
    }
    Ok(())
}

#[test]
fn polar_days_and_nights_have_no_change() -> TestResult {
    let sun = Schedule::Sun(Place::new(69.65, 18.96)?);
    for (day, night) in [("2026-06-21", false), ("2026-12-21", true)] {
        let start = utc(&format!("{day}T00:00:00Z"))?;
        for minutes in 0..1440 {
            let light = sun.at(start + TimeDelta::minutes(minutes), &Utc);
            assert_eq!((light.is_night(), light.progress() >= 1.0), (night, true));
        }
    }
    // At the poles themselves nothing divides by zero.
    let pole = Place::new(-90.0, 180.0)?;
    assert!(pole.sun_is_up(utc("2026-12-21T12:00:00Z")?));
    assert!(!pole.sun_is_up(utc("2026-06-21T12:00:00Z")?));
    Ok(())
}

#[test]
fn the_change_takes_a_minute_and_colors_switch_halfway() -> TestResult {
    let times = Schedule::Times {
        day: hour(7),
        night: hour(19),
    };
    let sunset = utc("2026-12-23T19:00:00Z")?;
    let after = |ms| times.at(sunset + TimeDelta::milliseconds(ms), &Utc);
    assert_eq!((after(-1).is_night(), after(-1).progress()), (false, 1.0));
    assert!(after(0).is_night() && after(0).progress() < 0.001);
    assert!((after(15_000).progress() - 0.25).abs() < 0.001);
    assert!(!after(29_900).night_colors() && after(30_100).night_colors());
    assert!(after(59_900).progress() < 1.0);
    assert_eq!(
        (after(60_100).is_night(), after(60_100).progress()),
        (true, 1.0)
    );
    // The morning works the same way.
    let sunrise = utc("2026-12-24T07:00:10Z")?;
    let morning = times.at(sunrise, &Utc);
    assert!(!morning.is_night() && morning.night_colors() && morning.progress() < 0.2);

    // Sunset by the sun: found just as precisely.
    let sun = Schedule::Sun(Place::new(51.48, 0.0)?);
    let mut at = utc("2026-12-21T15:45:00Z")?;
    while !sun.at(at, &Utc).is_night() {
        at += TimeDelta::milliseconds(500);
    }
    assert!(sun.at(at, &Utc).progress() < 0.02);
    let later = sun.at(at + TimeDelta::seconds(30), &Utc).progress();
    assert!((later - 0.5).abs() < 0.02, "{later}");
    Ok(())
}

#[test]
fn fixed_times_are_local_and_may_span_midnight() -> TestResult {
    let zone = FixedOffset::west_opt(7 * 3600).ok_or("offset")?;
    let at = |schedule: &Schedule, text: &str| -> Result<bool, chrono::ParseError> {
        Ok(schedule.at(utc(text)?, &zone).is_night())
    };
    let normal = Schedule::Times {
        day: hour(7),
        night: hour(19),
    };
    assert!(at(&normal, "2026-12-23T06:30:00-07:00")?);
    assert!(!at(&normal, "2026-12-23T12:00:00-07:00")?);
    assert!(at(&normal, "2026-12-23T23:59:00-07:00")?);
    let night_shift = Schedule::Times {
        day: hour(20),
        night: hour(6),
    };
    assert!(!at(&night_shift, "2026-12-23T02:00:00-07:00")?);
    assert!(at(&night_shift, "2026-12-23T12:00:00-07:00")?);
    assert!(!at(&night_shift, "2026-12-23T21:00:00-07:00")?);
    Ok(())
}

fn rejected_field(toml: &str) -> Option<String> {
    match TrellisConfig::parse_and_validate(&format!("[theme.daylight]\n{toml}\n")) {
        Err(ProtoError::Validation { field, .. }) => Some(field),
        _ => None,
    }
}

#[test]
fn places_and_times_come_in_pairs_and_in_range() -> TestResult {
    for ok in [
        "",
        "latitude = 90\nlongitude = -180",
        "latitude = -33.87\nlongitude = 151.21",
        "day_starts = \"07:30\"\nnight_starts = \"18:05\"",
    ] {
        TrellisConfig::parse_and_validate(&format!("[theme.daylight]\n{ok}\n"))?;
    }
    for (bad, field) in [
        ("latitude = 1", "longitude"),
        ("longitude = 1", "latitude"),
        ("latitude = 90.1\nlongitude = 0", "latitude"),
        ("latitude = nan\nlongitude = 0", "latitude"),
        ("latitude = 0\nlongitude = 180.1", "longitude"),
        ("day_starts = \"07:00\"", "night_starts"),
        ("night_starts = \"07:00\"", "day_starts"),
        (
            "day_starts = \"25:00\"\nnight_starts = \"07:00\"",
            "day_starts",
        ),
        (
            "day_starts = \"07:00\"\nnight_starts = \"dusk\"",
            "night_starts",
        ),
        (
            "day_starts = \"07:00\"\nnight_starts = \"07:00\"",
            "night_starts",
        ),
        (
            "latitude = 0\nlongitude = 0\nday_starts = \"07:00\"\nnight_starts = \"08:00\"",
            "day_starts",
        ),
    ] {
        assert_eq!(
            rejected_field(bad),
            Some(format!("theme.daylight.{field}")),
            "{bad}"
        );
    }
    Ok(())
}

#[test]
fn night_keys_replace_the_days_and_only_at_night() {
    let mut theme = ThemeConfig {
        border_focused_end: Some("#00ff00".to_owned()),
        wallpaper: Some("/day.png".to_owned()),
        ..ThemeConfig::default()
    };
    let night = Daylight {
        night: true,
        progress: 1.0,
    };
    assert!(!theme.follows_daylight());
    assert!(matches!(theme.under(night), Cow::Borrowed(_)));
    assert_eq!(theme.light_now(), Daylight::DAY);

    theme.accent_night = Some("#f2a65a".to_owned());
    assert!(theme.follows_daylight());
    let dark = theme.under(night).into_owned();
    assert_eq!(dark.accent, "#f2a65a");
    assert_eq!(dark.border_focused, theme.border_focused);
    assert_eq!(dark.border_focused_end, theme.border_focused_end);
    assert_eq!(dark.wallpaper, theme.wallpaper);

    theme.border_focused_night = Some("#aa5500".to_owned());
    theme.wallpaper_night = Some("/night.png".to_owned());
    let dark = theme.under(night).into_owned();
    assert_eq!(dark.border_focused, "#aa5500");
    assert_eq!(dark.border_focused_end, None, "the day's end would clash");
    assert_eq!(dark.wallpaper.as_deref(), Some("/night.png"));
    assert_eq!(*theme.under(Daylight::DAY), theme);
}

#[test]
fn each_night_key_alone_counts() {
    let base = ThemeConfig::default();
    for theme in [
        ThemeConfig {
            wallpaper_night: Some("/n.png".to_owned()),
            ..base.clone()
        },
        ThemeConfig {
            border_focused_night: Some("#aa5500".to_owned()),
            ..base
        },
    ] {
        assert!(theme.follows_daylight());
    }
}

#[test]
fn the_clock_says_since_when_within_the_window_asked_about() -> TestResult {
    let times = Schedule::Times {
        day: hour(7),
        night: hour(19),
    };
    let window = TimeDelta::minutes(30);
    let at = |text: &str| -> Result<Phase, chrono::ParseError> {
        Ok(times.since_change(utc(text)?, &Utc, window))
    };
    assert_eq!(
        at("2026-12-23T18:59:59Z")?,
        Phase {
            night: false,
            since: None
        }
    );
    // Found to within a 16000th of the window, here a ninth of a second.
    for (text, night, secs) in [
        ("2026-12-23T19:00:00Z", true, 0),
        ("2026-12-23T19:10:00Z", true, 600),
        ("2026-12-23T19:29:59Z", true, 1799),
        ("2026-12-24T07:20:00Z", false, 1200),
    ] {
        let phase = at(text)?;
        let since = phase.since.ok_or("no change found")?;
        assert_eq!(phase.night, night, "{text}");
        let off = (since - TimeDelta::seconds(secs)).num_milliseconds().abs();
        assert!(off <= 120, "{text}: {since}");
    }
    assert_eq!(at("2026-12-23T19:30:00Z")?.since, None);
    assert_eq!(at("2026-12-24T03:00:00Z")?.since, None);
    // A time before all clocks is "long ago", not a panic.
    let first = times.since_change(DateTime::<Utc>::MIN_UTC, &Utc, window);
    assert_eq!(first.since, None);
    Ok(())
}
