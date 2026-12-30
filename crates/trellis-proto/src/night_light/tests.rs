//! The colour of a temperature, the evening's course, the fade, the modes and the limits.

use super::*;
use crate::TrellisConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const fn config(temperature: u16, transition_minutes: u16) -> NightLightConfig {
    NightLightConfig {
        enabled: true,
        temperature,
        transition_minutes,
    }
}

const fn phase(night: bool, since_secs: Option<i64>) -> Phase {
    Phase {
        night,
        since: match since_secs {
            Some(secs) => Some(TimeDelta::seconds(secs)),
            None => None,
        },
    }
}

fn close(a: f64, b: f64, within: f64) -> bool {
    (a - b).abs() <= within
}

#[test]
fn neutral_changes_nothing_and_is_where_the_range_ends() {
    assert_eq!(channel_factors(NEUTRAL_KELVIN), [1.0; 3]);
    // Colder than neutral is not offered: it is clamped.
    assert_eq!(channel_factors(u16::MAX), [1.0; 3]);
    assert_eq!(channel_factors(0), channel_factors(MIN_KELVIN));
    // Just below neutral the formula takes over without a visible step.
    for factor in channel_factors(NEUTRAL_KELVIN - 1) {
        assert!(close(factor, 1.0, 0.002), "{factor}");
    }
}

/// Reference values from the same series worked out separately (a few lines of Python, kept
/// to four places), so a slip in the port shows.
#[test]
fn known_temperatures_have_the_expected_colour() {
    let cases = [
        (1700, [1.0, 0.4985, 0.0]),
        (1904, [1.0, 0.5348, 0.0125]),
        (2000, [1.0, 0.5487, 0.1131]),
        (2500, [1.0, 0.6393, 0.2951]),
        (3000, [1.0, 0.7166, 0.4270]),
        (4000, [1.0, 0.8360, 0.6264]),
        (4500, [1.0, 0.8811, 0.7180]),
        (5500, [1.0, 0.9505, 0.8747]),
        (6499, [0.9997, 1.0, 0.9992]),
    ];
    for (kelvin, want) in cases {
        for (got, want) in channel_factors(kelvin).into_iter().zip(want) {
            assert!(
                close(got, want, 0.000_06),
                "{kelvin} K: {got} is not {want}"
            );
        }
    }
}

#[test]
fn warmer_never_adds_blue_or_green_and_never_takes_red() {
    let mut last = channel_factors(MIN_KELVIN);
    for kelvin in MIN_KELVIN..=NEUTRAL_KELVIN {
        let now = channel_factors(kelvin);
        let [r, g, b] = now;
        assert!(r > 0.997, "red at {kelvin} K: {r}");
        assert!((0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b));
        assert!(g <= r + 0.001 && b <= g + 0.002, "order at {kelvin} K");
        // No step from one kelvin to the next, across the joins at 2222, 2500 and 4000 K too.
        // The largest is where blue leaves zero (the display curve is steep there).
        for (was, is) in last.iter().zip(now) {
            assert!(is >= was - 0.000_4, "{kelvin} K: {was} -> {is}");
            assert!(is - was < 0.013, "{kelvin} K jumps: {was} -> {is}");
        }
        last = now;
    }
}

#[test]
fn a_ramp_is_a_straight_line_up_to_the_factor() {
    assert_eq!(gamma_ramp(0, 1.0), Vec::<u16>::new());
    assert_eq!(gamma_ramp(1, 1.0), vec![0]);
    assert_eq!(gamma_ramp(2, 1.0), vec![0, u16::MAX]);
    assert_eq!(gamma_ramp(3, 0.5), vec![0, 16384, 32768]);
    let full = gamma_ramp(256, 1.0);
    assert_eq!(full.len(), 256);
    assert_eq!(full.get(1), Some(&257));
    assert_eq!(full.last(), Some(&u16::MAX));
    let warm = gamma_ramp(1024, 0.75);
    assert_eq!(warm.first(), Some(&0));
    assert_eq!(warm.last(), Some(&49151));
    assert!(warm.windows(2).all(|pair| pair.first() <= pair.get(1)));
    // Nonsense never darkens or overflows the screen.
    assert_eq!(gamma_ramp(2, f64::NAN), vec![0, u16::MAX]);
    assert_eq!(gamma_ramp(2, 7.0), vec![0, u16::MAX]);
    assert_eq!(gamma_ramp(2, -1.0), vec![0, 0]);
}

#[test]
fn the_evening_warms_and_the_morning_cools_over_the_transition() {
    let cfg = config(4500, 30);
    let want = |night, since| target_kelvin(NightMode::Schedule, &cfg, phase(night, since));
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    // Sunset: still neutral. Halfway: halfway. After half an hour: the night's temperature.
    assert!(near(want(true, Some(0)), 6500.0));
    assert!(near(want(true, Some(450)), 6000.0));
    assert!(near(want(true, Some(900)), 5500.0));
    assert!(near(want(true, Some(1800)), 4500.0));
    assert!(near(want(true, Some(99_999)), 4500.0));
    assert!(near(want(true, None), 4500.0));
    // Sunrise: still warm, then the same way back.
    assert!(near(want(false, Some(0)), 4500.0));
    assert!(near(want(false, Some(900)), 5500.0));
    assert!(near(want(false, Some(1800)), 6500.0));
    assert!(near(want(false, None), 6500.0));
    // A clock that ran backwards is the start, not a temperature outside the range.
    assert!(near(want(true, Some(-60)), 6500.0));
    assert!(near(course(Some(TimeDelta::seconds(30)), 0), 0.5));
}

#[test]
fn the_modes_decide_before_the_clock_does() {
    let cfg = config(3000, 30);
    for moment in [phase(true, None), phase(false, None), phase(true, Some(5))] {
        let want = |mode| target_kelvin(mode, &cfg, moment);
        assert!((want(NightMode::Off) - 6500.0).abs() < 0.01);
        assert!((want(NightMode::Paused) - 6500.0).abs() < 0.01);
        assert!((want(NightMode::Warm) - 3000.0).abs() < 0.01);
    }
    // A config from somewhere unchecked cannot push the screen past the limits.
    let wild = config(0, 30);
    let coldest = target_kelvin(NightMode::Warm, &wild, phase(true, None));
    assert!((coldest - f32::from(MIN_KELVIN)).abs() < 0.01);
}

#[test]
fn the_fade_has_a_top_speed_and_ends_exactly_on_the_target() {
    let ms = Duration::from_millis;
    assert!((approach(6500.0, 4500.0, ms(16)) - 6484.0).abs() < 0.01);
    assert!((approach(4500.0, 6500.0, ms(500)) - 5000.0).abs() < 0.01);
    // Two seconds for KWin's default distance, and never past the target.
    assert!((approach(6500.0, 4500.0, ms(2000)) - 4500.0).abs() < f32::EPSILON);
    assert!((approach(6500.0, 4500.0, ms(60_000)) - 4500.0).abs() < f32::EPSILON);
    assert!((approach(4500.0, 4500.0, ms(0)) - 4500.0).abs() < f32::EPSILON);
    // No time, no movement.
    assert!((approach(6500.0, 4500.0, ms(0)) - 6500.0).abs() < f32::EPSILON);
    assert!((approach(f32::NAN, 4500.0, ms(1)) - 4500.0).abs() < f32::EPSILON);
}

#[test]
fn the_display_is_set_in_steps_and_exactly_at_the_ends() {
    assert_eq!(stepped(6484.0, 4500), 6475);
    assert_eq!(stepped(6490.0, 4500), 6500);
    assert_eq!(stepped(4512.4, 4500), 4500);
    assert_eq!(stepped(4512.6, 4500), 4525);
    // The ends are the numbers themselves, also off the grid; next to them the grid again.
    assert_eq!(stepped(4321.0, 4321), 4321);
    assert_eq!(stepped(4321.4, 4321), 4321);
    assert_eq!(stepped(4321.6, 4321), 4325);
    assert_eq!(stepped(4321.0, 4500), 4325);
    assert_eq!(stepped(6500.0, 4321), 6500);
    assert_eq!(stepped(0.0, 4500), MIN_KELVIN);
    assert_eq!(stepped(90_000.0, 4500), NEUTRAL_KELVIN);
    assert_eq!(stepped(f32::NAN, 4500), NEUTRAL_KELVIN);
    // A night temperature from an unchecked config stays within the limits too.
    assert_eq!(stepped(100.0, 100), MIN_KELVIN);
    assert_eq!(whole_kelvin(4499.5), 4500);
    assert_eq!(whole_kelvin(f32::INFINITY), NEUTRAL_KELVIN);
    assert_eq!(whole_kelvin(-3.0), MIN_KELVIN);
}

#[test]
fn commands_have_words_and_set_modes() {
    use NightMode::{Off, Paused, Schedule, Warm};
    for cmd in NightCommand::ALL {
        assert_eq!(NightCommand::parse(cmd.as_str()), Some(cmd));
        assert_eq!(
            NightCommand::parse(&format!(" {}\n", cmd.as_str())),
            Some(cmd)
        );
    }
    for bad in ["", "ON", "night", "on off", "status"] {
        assert_eq!(NightCommand::parse(bad), None, "{bad:?}");
    }
    for from in [Off, Schedule, Paused, Warm] {
        assert_eq!(NightCommand::On.apply(from), Schedule);
        assert_eq!(NightCommand::Off.apply(from), Off);
        assert_eq!(NightCommand::Pause.apply(from), Paused);
        assert_eq!(NightCommand::Warm.apply(from), Warm);
    }
    assert_eq!(NightCommand::Toggle.apply(Off), Schedule);
    assert_eq!(NightCommand::Toggle.apply(Paused), Schedule);
    assert_eq!(NightCommand::Toggle.apply(Schedule), Off);
    assert_eq!(NightCommand::Toggle.apply(Warm), Off);
    assert_eq!(NightMode::from_config(true), Schedule);
    assert_eq!(NightMode::from_config(false), Off);
}

#[test]
fn a_pause_ends_in_the_morning_and_not_before() {
    use NightMode::{Off, Paused, Schedule, Warm};
    let young = TimeDelta::hours(1);
    let (night, dawn, day) = (
        phase(true, None),
        phase(false, Some(60)),
        phase(false, None),
    );
    for mode in [Paused, Warm] {
        // No sunrise seen yet: nothing ends it, whatever the time.
        for moment in [night, dawn, day, phase(true, Some(5))] {
            assert!(!mode.is_over(false, moment, young));
        }
        // Slept through the morning: it ends anyway, but not at exactly the limit.
        let limit = TimeDelta::hours(OVERRIDE_MAX_AGE_HOURS);
        assert!(!mode.is_over(false, night, limit));
        assert!(mode.is_over(false, night, limit + TimeDelta::seconds(1)));
        assert!(!mode.is_over(false, night, TimeDelta::hours(-50)));
    }
    // A forced warm screen is handed to the morning at sunrise, which cools it slowly.
    assert!(Warm.is_over(true, dawn, young));
    assert!(Warm.is_over(true, day, young));
    // A pause waits until the morning's change is over, or the next night has come.
    assert!(!Paused.is_over(true, dawn, young));
    assert!(Paused.is_over(true, day, young));
    assert!(Paused.is_over(true, phase(true, Some(5)), young));
    for mode in [Off, Schedule] {
        assert!(!mode.is_over(true, day, TimeDelta::days(400)));
        assert_eq!(mode.or_what_it_resumes(Paused), mode);
    }
    assert_eq!(Paused.or_what_it_resumes(Off), Off);
    assert_eq!(Warm.or_what_it_resumes(Schedule), Schedule);
}

#[test]
fn the_config_is_off_by_default_and_checked() -> TestResult {
    let cfg = TrellisConfig::default();
    assert!(!cfg.night_light.enabled);
    assert_eq!(cfg.night_light.temperature, 4500);
    assert_eq!(cfg.night_light.transition_minutes, 30);
    let parse = |body: &str| TrellisConfig::parse_and_validate(&format!("[night_light]\n{body}"));
    let field = |body: &str| match parse(body) {
        Err(ProtoError::Validation { field, .. }) => Some(field),
        _ => None,
    };
    let on = parse("enabled = true\ntemperature = 1700\ntransition_minutes = 180")?;
    assert_eq!(on.night_light, config(1700, 180));
    assert_eq!(
        parse("temperature = 6500\ntransition_minutes = 1")?
            .night_light
            .temperature,
        6500
    );
    let temperature = Some("night_light.temperature".to_owned());
    assert_eq!(field("temperature = 1699"), temperature);
    assert_eq!(field("temperature = 6501"), temperature);
    assert_eq!(field("temperature = 0"), temperature);
    let minutes = Some("night_light.transition_minutes".to_owned());
    assert_eq!(field("transition_minutes = 0"), minutes);
    assert_eq!(field("transition_minutes = 181"), minutes);
    assert!(parse("temperature = -4").is_err());
    assert!(parse("warmth = 3").is_err(), "unknown keys are refused");
    // It survives being written out.
    let back = TrellisConfig::parse_and_validate(&on.to_toml_string()?)?;
    assert_eq!(back, on);
    assert_eq!(config(4500, 45).window(), TimeDelta::minutes(45));
    Ok(())
}

#[test]
fn the_status_round_trips_and_reads_in_plain_words() -> TestResult {
    let status = NightStatus {
        mode: NightMode::Schedule,
        resumes: NightMode::Schedule,
        night: true,
        kelvin: 5000,
        target_kelvin: 4500,
        night_kelvin: 4500,
        means: NightMeans::Gamma,
        compositor_pid: Some(7),
    };
    assert_eq!(NightStatus::from_json(&status.to_json()?)?, status);
    let text = status.describe();
    assert!(text.contains("it is night, 4500 K"), "{text}");
    assert!(text.contains("at 5000 K, on its way to 4500 K"), "{text}");
    assert!(text.contains("gamma table"), "{text}");
    let off = NightStatus::default();
    assert!(
        off.describe()
            .starts_with("Night light is off.\nThe screen is at 6500 K (")
    );
    for (mode, word) in [
        (NightMode::Paused, "paused until the next morning"),
        (NightMode::Warm, "held warm at 4500 K"),
    ] {
        let text = NightStatus {
            mode,
            ..status.clone()
        }
        .describe();
        assert!(text.contains(word), "{text}");
    }
    let long = format!("{{\"mode\":\"off\"{}}}", " ".repeat(5000));
    assert!(NightStatus::from_json(&long).is_err());
    assert!(NightStatus::from_json("{\"mode\":\"blue\"}").is_err());
    assert_eq!(
        trigger_path(Path::new("/run/u")),
        Path::new("/run/u/trellis/night.trigger")
    );
    assert_eq!(
        status_path(Path::new("/run/u")),
        Path::new("/run/u/trellis/night.json")
    );
    Ok(())
}
