//! The clock: `now`, `clock_time`, `format_time`, `time_at`, `seconds_until`, `format_duration` and
//! `describe_duration`.
//!
//! All of them use the frame's one fixed time in the user's time zone, so a widget never shows
//! two different seconds and a test can choose the moment.

use std::fmt::Write as _;

use chrono::{
    DateTime, Datelike as _, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike as _,
};
use rhai::{Dynamic, Map};

use super::{ApiResult, ClockPart, Frame, Registrar, SharedFrame, number_of};

/// Longest `format_time` pattern, in bytes.
const MAX_PATTERN_LEN: usize = 64;

/// Registers the time functions.
pub(super) fn register(r: &mut Registrar<'_>, frame: &SharedFrame) {
    let clock = |frame: &SharedFrame| {
        let frame = frame.clone();
        move |part| read_clock(&mut frame.lock(), part)
    };
    let now = clock(frame);
    add!(r, "now", move || now_map(&now(ClockPart::Second)));
    let now = clock(frame);
    add!(r, "format_time", move |pattern: &str| {
        format_time(&now(part_shown(pattern)), pattern)
    });
    add!(r, "format_time", |unix: i64, pattern: &str| {
        format_time(&moment(unix)?, pattern)
    });
    let shared = frame.clone();
    add!(r, "clock_time", move || {
        let mut frame = shared.lock();
        let now = read_clock(&mut frame, ClockPart::Minute);
        format_time(&now, clock_pattern(frame.twelve_hour))
    });
    let shared = frame.clone();
    add!(r, "clock_time", move |unix: i64| {
        format_time(&moment(unix)?, clock_pattern(shared.lock().twelve_hour))
    });
    let now = clock(frame);
    add!(r, "time_at", move |text: &str| -> ApiResult<i64> {
        // Only which day it is.
        let now = now(ClockPart::Minute);
        Ok(match parse_moment("time_at", text)? {
            Moment::TimeOfDay(time) => local(now.date_naive().and_time(time))?,
            Moment::Date(moment) => local(moment)?,
        }
        .timestamp())
    });
    let now = clock(frame);
    add!(r, "seconds_until", move |text: &str| {
        seconds_until(&now(ClockPart::Second), text)
    });
    add!(
        r,
        "format_duration",
        |seconds: Dynamic| -> ApiResult<String> {
            Ok(format_duration(whole_seconds("format_duration", &seconds)?))
        }
    );
    add!(
        r,
        "describe_duration",
        |seconds: Dynamic| -> ApiResult<String> {
            Ok(describe_duration(whole_seconds(
                "describe_duration",
                &seconds,
            )?))
        },
    );
}

fn moment(unix: i64) -> ApiResult<DateTime<Local>> {
    let time = DateTime::from_timestamp(unix, 0).ok_or("that time is out of range")?;
    Ok(time.with_timezone(&Local))
}

const fn clock_pattern(twelve_hour: bool) -> &'static str {
    if twelve_hour { "%-I:%M %p" } else { "%H:%M" }
}

fn read_clock(frame: &mut Frame, part: ClockPart) -> DateTime<Local> {
    frame.used_time = Some(frame.used_time.map_or(part, |before| before.min(part)));
    frame.now
}

/// The shortest part of the clock that `pattern` shows, found by trying it out.
fn part_shown(pattern: &str) -> ClockPart {
    let at = |nanos| {
        let time = DateTime::from_timestamp(0, 0)? + chrono::TimeDelta::nanoseconds(nanos);
        format_time(&time.with_timezone(&Local), pattern).ok()
    };
    // Another second, and another part of it.
    if at(0) == at(1_234_567_891) {
        ClockPart::Minute
    } else {
        ClockPart::Second
    }
}

fn now_map(now: &DateTime<Local>) -> Map {
    let mut map = Map::new();
    let mut put = |key: &str, value: i64| map.insert(key.into(), value.into());
    put("year", i64::from(now.year()));
    put("month", i64::from(now.month()));
    put("day", i64::from(now.day()));
    put("hour", i64::from(now.hour()));
    put("minute", i64::from(now.minute()));
    put("second", i64::from(now.second()));
    put("weekday", i64::from(now.weekday().number_from_monday()));
    put("unix", now.timestamp());
    map
}

fn format_time(time: &DateTime<Local>, pattern: &str) -> ApiResult<String> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(
            format!("format_time: the pattern is longer than {MAX_PATTERN_LEN} bytes").into(),
        );
    }
    let mut out = String::new();
    // chrono reports an unknown specifier as a formatting error.
    write!(out, "{}", time.format(pattern))
        .map_err(|_| format!("format_time: \"{pattern}\" is not a valid pattern"))?;
    Ok(out)
}

/// What a script means by `"17:00"` or `"2026-12-31 18:00"`.
enum Moment {
    TimeOfDay(NaiveTime),
    Date(NaiveDateTime),
}

fn parse_moment(function: &str, text: &str) -> ApiResult<Moment> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    for pattern in ["%H:%M", "%H:%M:%S", "%I:%M %p", "%I:%M%p"] {
        if let Ok(time) = NaiveTime::parse_from_str(&upper, pattern) {
            return Ok(Moment::TimeOfDay(time));
        }
    }
    // "5 PM": chrono will not parse a time without minutes.
    if let Some((hour, half)) = upper
        .strip_suffix("AM")
        .map(|hour| (hour, 0))
        .or_else(|| upper.strip_suffix("PM").map(|hour| (hour, 12)))
        && let Ok(hour @ 1..=12) = hour.trim().parse::<u32>()
        && let Some(time) = NaiveTime::from_hms_opt(hour % 12 + half, 0, 0)
    {
        return Ok(Moment::TimeOfDay(time));
    }
    for pattern in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(moment) = NaiveDateTime::parse_from_str(text, pattern) {
            return Ok(Moment::Date(moment));
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Ok(Moment::Date(date.and_time(NaiveTime::MIN)));
    }
    Err(format!(
        "{function}: \"{text}\" is not a time; use \"17:00\", \"5:00 PM\", \"2026-12-31\" or \"2026-12-31 18:00\""
    )
    .into())
}

/// `moment` in the user's time zone. In the hour a clock change skips, the hour after it.
fn local(moment: NaiveDateTime) -> ApiResult<DateTime<Local>> {
    let resolve = |moment: NaiveDateTime| moment.and_local_timezone(Local).earliest();
    resolve(moment)
        .or_else(|| resolve(moment.checked_add_signed(chrono::TimeDelta::hours(1))?))
        .ok_or_else(|| "that time does not exist".into())
}

fn seconds_until(now: &DateTime<Local>, text: &str) -> ApiResult<i64> {
    let target = match parse_moment("seconds_until", text)? {
        Moment::Date(moment) => local(moment)?,
        Moment::TimeOfDay(time) => {
            let today = local(now.date_naive().and_time(time))?;
            if today > *now {
                today
            } else {
                let tomorrow = now
                    .date_naive()
                    .checked_add_days(Days::new(1))
                    .ok_or("seconds_until: that date is out of range")?;
                local(tomorrow.and_time(time))?
            }
        }
    };
    Ok(target.timestamp().saturating_sub(now.timestamp()))
}

fn whole_seconds(function: &str, value: &Dynamic) -> ApiResult<u64> {
    let seconds = number_of(function, value)?;
    // Negative and absurd values saturate; NaN becomes 0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = seconds as u64;
    Ok(whole)
}

/// `7509` as `"2:05:09"`, `125` as `"2:05"`.
fn format_duration(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `7509` as `"2h 5m"`: the two largest units.
fn describe_duration(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    let day_word = if days == 1 { "day" } else { "days" };
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d} {day_word}"),
        (d, h, _) => format!("{d} {day_word} {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Wednesday 23 December 2026, 14:30:05: no zone changes its clocks that week.
    fn afternoon() -> Result<DateTime<Local>, &'static str> {
        Local
            .with_ymd_and_hms(2026, 12, 23, 14, 30, 5)
            .earliest()
            .ok_or("no such time")
    }

    #[test]
    fn a_pattern_turns_over_as_often_as_what_it_shows() {
        for pattern in ["%H:%M", "%-I:%M %p", "%A %d %B", "", "%Y"] {
            assert_eq!(part_shown(pattern), ClockPart::Minute, "{pattern}");
        }
        for pattern in ["%H:%M:%S", "%T", "%s", "%c", "%.3f", "%X"] {
            assert_eq!(part_shown(pattern), ClockPart::Second, "{pattern}");
        }
    }

    #[test]
    fn a_countdown_runs_to_the_next_such_time() -> TestResult {
        let now = afternoon()?;
        let until = |text: &str| seconds_until(&now, text);
        let to_five = 2 * 3600 + 29 * 60 + 55;
        for text in ["17:00", "5 PM", "5pm", "5:00 PM", "17:00:00", " 05:00 pm "] {
            assert_eq!(until(text)?, to_five, "{text}");
        }
        assert_eq!(until("14:30:05")?, 86_400, "now means tomorrow");
        assert_eq!(until("12 AM")?, 9 * 3600 + 29 * 60 + 55);
        assert_eq!(until("2026-12-23 14:30")?, -5, "a past date is negative");
        assert_eq!(until("2026-12-24")?, until("00:00")?);
        for bad in ["", "25:00", "13 PM", "0 AM", "soon", "2026-13-01"] {
            assert!(until(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(125), "2:05");
        assert_eq!(format_duration(3600), "1:00:00");
        assert_eq!(format_duration(7509), "2:05:09");
        assert_eq!(describe_duration(59), "59 s");
        assert_eq!(describe_duration(60), "1 min");
        assert_eq!(describe_duration(3600), "1h");
        assert_eq!(describe_duration(7509), "2h 5m");
        assert_eq!(describe_duration(86_400), "1 day");
        assert_eq!(describe_duration(2 * 86_400 + 7200), "2 days 2h");
    }

    #[test]
    fn patterns_are_checked() -> TestResult {
        let now = afternoon()?;
        assert_eq!(
            format_time(&now, "%A %-d %B, %H:%M")?,
            "Wednesday 23 December, 14:30"
        );
        assert!(format_time(&now, "%Q").is_err());
        assert!(format_time(&now, &"%A".repeat(40)).is_err());
        Ok(())
    }

    #[test]
    fn the_clock_reads_like_the_users() -> TestResult {
        let now = afternoon()?;
        assert_eq!(format_time(&now, clock_pattern(true))?, "2:30 PM");
        assert_eq!(format_time(&now, clock_pattern(false))?, "14:30");
        assert!(moment(i64::MAX).is_err());
        Ok(())
    }

    #[test]
    fn odd_lengths_saturate() -> TestResult {
        assert_eq!(whole_seconds("f", &Dynamic::from(-5_i64))?, 0);
        assert_eq!(whole_seconds("f", &Dynamic::from(f64::NAN))?, 0);
        assert_eq!(whole_seconds("f", &Dynamic::from(59.9_f64))?, 59);
        Ok(())
    }
}
