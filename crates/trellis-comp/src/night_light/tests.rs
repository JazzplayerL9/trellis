//! The controller over an evening, a night and a morning, with clocks the test sets; the
//! trigger and status files; `trellis-night`.

use chrono::{Local, TimeDelta, TimeZone as _};
use trellis_proto::night_light::FADE_KELVIN_PER_SEC;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A clock for both kinds of time: `wall` is the time of day, `steady` the loop's clock.
struct Clock {
    wall: DateTime<Utc>,
    steady: Instant,
}

impl Clock {
    /// 2026-12-23 at `hour`:`minute`, local time.
    fn at(hour: u32, minute: u32) -> Result<Self, &'static str> {
        let wall = Local
            .with_ymd_and_hms(2026, 12, 23, hour, minute, 0)
            .single();
        Ok(Self {
            wall: wall.ok_or("no such time")?.to_utc(),
            steady: Instant::now(),
        })
    }

    fn pass(&mut self, time: Duration) -> Result<(), chrono::OutOfRangeError> {
        self.wall += TimeDelta::from_std(time)?;
        self.steady += time;
        Ok(())
    }

    fn tick(&self, light: &mut NightLight, config: &TrellisConfig) -> bool {
        light.tick(config, self.wall, self.steady, false)
    }

    /// Ticks every 16 ms for `time`, as the fast tick does, and returns the largest change of
    /// the display between two ticks.
    fn run(
        &mut self,
        light: &mut NightLight,
        config: &TrellisConfig,
        time: Duration,
    ) -> Result<u16, chrono::OutOfRangeError> {
        let frame = Duration::from_millis(16);
        let mut largest = 0;
        let mut passed = Duration::ZERO;
        while passed < time {
            let before = light.kelvin();
            self.pass(frame)?;
            passed += frame;
            let _ = self.tick(light, config);
            largest = largest.max(light.kelvin().abs_diff(before));
        }
        Ok(largest)
    }
}

/// Night light on, day from 07:00 to 19:00, 4500 K, 30 minutes.
fn config() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.night_light.enabled = true;
    config.theme.daylight.day_starts = Some("07:00".to_owned());
    config.theme.daylight.night_starts = Some("19:00".to_owned());
    config
}

fn dir(name: &str) -> std::io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "trellis-night-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn off_by_default_and_then_nothing_ever_moves() -> TestResult {
    let config = TrellisConfig::default();
    let mut light = NightLight::default();
    assert_eq!(light.kelvin(), NEUTRAL_KELVIN);
    let mut clock = Clock::at(18, 0)?;
    for _ in 0..(8 * 60) {
        assert!(!clock.tick(&mut light, &config));
        assert_eq!((light.kelvin(), light.fading()), (NEUTRAL_KELVIN, false));
        clock.pass(Duration::from_secs(120))?;
    }
    assert_eq!(light.mode(), NightMode::Off);
    assert!(
        !light.status(&config).night,
        "off does not look at the clock"
    );
    Ok(())
}

#[test]
fn the_evening_warms_slowly_in_steps_and_without_a_fade() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(18, 59)?;
    let _ = clock.tick(&mut light, &config);
    assert_eq!(light.kelvin(), NEUTRAL_KELVIN);
    let (mut last, mut sets) = (NEUTRAL_KELVIN, 0);
    // The idle tick, four times a second, through sunset and the half hour after it.
    for _ in 0..(32 * 60 * 4) {
        clock.pass(Duration::from_millis(250))?;
        let changed = clock.tick(&mut light, &config);
        let now = light.kelvin();
        assert!(!light.fading(), "the course never needs the fast tick");
        assert_eq!(changed, now != last);
        assert!(now <= last && last - now <= 25, "{last} -> {now}");
        assert_eq!(now % 25, 0);
        sets += u32::from(changed);
        last = now;
    }
    assert_eq!(last, 4500);
    assert_eq!(
        sets, 80,
        "2000 K in steps of 25 K: the display is set 80 times"
    );
    // And then never again that night.
    for _ in 0..100 {
        clock.pass(Duration::from_secs(300))?;
        assert!(!clock.tick(&mut light, &config));
    }
    Ok(())
}

#[test]
fn halfway_through_the_evening_it_is_halfway() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let clock = Clock::at(19, 15)?;
    // The first look is not faded to: nobody has seen another colour from this compositor.
    assert!(clock.tick(&mut light, &config));
    assert_eq!((light.kelvin(), light.fading()), (5500, false));
    assert!(light.status(&config).night);
    Ok(())
}

#[test]
fn the_morning_cools_again() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(6, 59)?;
    let _ = clock.tick(&mut light, &config);
    assert_eq!(light.kelvin(), 4500);
    clock.pass(Duration::from_secs(60))?;
    for (minutes, want) in [(0, 4500), (15, 5500), (30, 6500), (120, 6500)] {
        let mut then = Clock::at(7, 0)?;
        then.steady = clock.steady;
        // Minute by minute, so that no step is larger than the display's.
        for _ in 0..=(minutes * 4) {
            let _ = then.tick(&mut light, &config);
            then.pass(Duration::from_secs(15))?;
        }
        then.wall = Clock::at(7, 0)?.wall + TimeDelta::minutes(i64::from(minutes));
        let _ = then.tick(&mut light, &config);
        assert_eq!(light.kelvin(), want, "{minutes} minutes after sunrise");
        clock.steady = then.steady;
    }
    Ok(())
}

#[test]
fn a_lid_opened_after_sunset_is_faded_not_switched() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(17, 0)?;
    let _ = clock.tick(&mut light, &config);
    // Asleep until ten at night; the loop's clock stood still meanwhile.
    clock.wall = Clock::at(22, 0)?.wall;
    clock.steady += Duration::from_millis(250);
    assert!(
        !clock.tick(&mut light, &config),
        "the fade starts from where it was"
    );
    assert!(light.fading());
    let largest = clock.run(&mut light, &config, Duration::from_millis(1900))?;
    assert!(light.fading(), "2000 K take two seconds");
    assert!(light.kelvin() > 4500 && light.kelvin() < 4700);
    let last = clock.run(&mut light, &config, Duration::from_millis(200))?;
    assert_eq!((light.kelvin(), light.fading()), (4500, false));
    // 16 ms at 1000 K/s are 16 K: the display moves by one step at a time.
    assert_eq!(largest.max(last), 25);
    Ok(())
}

#[test]
fn a_changed_temperature_shows_at_once_and_without_a_jump() -> TestResult {
    let mut config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    assert_eq!(light.kelvin(), 4500);
    clock.pass(Duration::from_secs(40))?;
    let _ = clock.tick(&mut light, &config);

    config.night_light.temperature = 3010;
    clock.pass(Duration::from_millis(250))?;
    let _ = clock.tick(&mut light, &config);
    assert!(light.fading(), "seen at the first tick after the change");
    assert_eq!(light.status(&config).target_kelvin, 3010);
    let largest = clock.run(&mut light, &config, Duration::from_millis(1400))?;
    assert!(light.fading());
    let last = clock.run(&mut light, &config, Duration::from_millis(200))?;
    assert_eq!((light.kelvin(), light.fading()), (3010, false));
    assert!(largest.max(last) <= 25, "{largest} {last}");
    // Its speed is the one promised.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let needs = Duration::from_millis((1490.0 / FADE_KELVIN_PER_SEC * 1000.0) as u64);
    assert!(needs > Duration::from_millis(1400) && needs < Duration::from_millis(1600));

    // Back up is faded the same way.
    config.night_light.temperature = 6500;
    let _ = clock.run(&mut light, &config, Duration::from_millis(300))?;
    assert!(light.fading() && light.kelvin() > 3010);
    let _ = clock.run(&mut light, &config, Duration::from_secs(4))?;
    assert_eq!((light.kelvin(), light.fading()), (6500, false));
    Ok(())
}

#[test]
fn commands_take_effect_at_once_and_a_pause_ends_at_sunrise() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    assert_eq!(light.mode(), NightMode::Schedule);

    assert_eq!(
        light.apply(NightCommand::Pause, clock.wall),
        NightMode::Paused
    );
    let largest = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!((light.kelvin(), light.fading()), (6500, false));
    assert_eq!(largest, 25);
    // Still paused before sunrise and while the morning would cool the screen (it must not
    // turn warm at sunrise); on again after that, and warm the next evening.
    for (hour, minute, mode) in [
        (6, 59, NightMode::Paused),
        (7, 1, NightMode::Paused),
        (7, 29, NightMode::Paused),
        (7, 31, NightMode::Schedule),
    ] {
        clock.wall = Clock::at(hour, minute)?.wall + TimeDelta::days(1);
        let largest = clock.run(&mut light, &config, SECOND)?;
        assert_eq!((light.mode(), light.kelvin(), largest), (mode, 6500, 0));
    }
    clock.wall = Clock::at(22, 0)?.wall + TimeDelta::days(1);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 4500);

    // Off is a pause too; toggle ends it.
    let off = light.apply(NightCommand::Off, clock.wall);
    assert_eq!(off, NightMode::Paused);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 6500);
    assert_eq!(
        light.apply(NightCommand::Toggle, clock.wall),
        NightMode::Schedule
    );
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 4500);
    Ok(())
}

/// The first user typed `warm`, `off` and `warm` to try it out, and from the next morning on the
/// night light was off for good.
#[test]
fn off_never_lasts_longer_than_the_night() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let evening = |light: &mut NightLight, clock: &mut Clock, day| -> Result<u16, _> {
        for (hour, minute) in [(7, 1), (12, 0), (22, 0)] {
            let wall = Clock::at(hour, minute)?.wall;
            clock.wall = wall + TimeDelta::days(day);
            let _ = clock.run(light, &config, Duration::from_secs(3))?;
        }
        Ok::<_, Box<dyn std::error::Error>>(light.kelvin())
    };
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    for cmd in [NightCommand::Warm, NightCommand::Off, NightCommand::Warm] {
        let _ = light.apply(cmd, clock.wall);
        let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    }
    assert_eq!(evening(&mut light, &mut clock, 1)?, 4500);
    let _ = light.apply(NightCommand::Toggle, clock.wall);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 6500);
    assert_eq!(evening(&mut light, &mut clock, 2)?, 4500);

    // By day it ends the preview, and the coming night is warm.
    for cmd in [NightCommand::Warm, NightCommand::Off] {
        clock.wall = Clock::at(15, 0)?.wall + TimeDelta::days(3);
        let _ = light.apply(cmd, clock.wall);
        let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    }
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Schedule, 6500));
    clock.wall = Clock::at(22, 0)?.wall + TimeDelta::days(3);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 4500);

    // In the morning, while it still cools, it is neutral at once and stays so.
    clock.wall = Clock::at(7, 5)?.wall + TimeDelta::days(4);
    let _ = clock.run(&mut light, &config, SECOND)?;
    let _ = light.apply(NightCommand::Off, clock.wall);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Paused, 6500));
    clock.wall = Clock::at(22, 0)?.wall + TimeDelta::days(4);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 4500);
    Ok(())
}

#[test]
fn an_off_left_by_an_older_version_does_not_beat_the_setting() -> TestResult {
    let dir = dir("old-off")?;
    let config = config();
    let clock = Clock::at(23, 0)?;
    let mut old = NightLight::default();
    old.enable_files(&dir, &config);
    (old.mode, old.resumes) = (NightMode::Off, NightMode::Off);
    let _ = clock.tick(&mut old, &config);
    old.hand_over(&config);
    let mut next = NightLight::default();
    next.enable_files(&dir, &config);
    let _ = clock.tick(&mut next, &config);
    assert_eq!((next.mode(), next.kelvin()), (NightMode::Schedule, 4500));
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn warm_by_day_shows_the_night_and_ends_at_the_next_sunrise() -> TestResult {
    let mut config = config();
    config.night_light.enabled = false;
    let mut light = NightLight::default();
    let mut clock = Clock::at(12, 0)?;
    let _ = clock.tick(&mut light, &config);
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Off, 6500));
    assert_eq!(light.apply(NightCommand::Warm, clock.wall), NightMode::Warm);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 4500);
    // Through sunset and the night it stays; the morning ends it.
    for (hour, mode) in [(19, NightMode::Warm), (23, NightMode::Warm)] {
        clock.wall = Clock::at(hour, 30)?.wall;
        let _ = clock.run(&mut light, &config, SECOND)?;
        assert_eq!((light.mode(), light.kelvin()), (mode, 4500));
    }
    // With the night light off in the settings, that is what the morning returns to.
    clock.wall = Clock::at(7, 0)?.wall + TimeDelta::days(1);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Off, 6500));

    // With it on, the morning takes over where the warm screen was.
    config.night_light.enabled = true;
    clock.wall = Clock::at(12, 0)?.wall + TimeDelta::days(1);
    let _ = clock.run(&mut light, &config, SECOND)?;
    let _ = light.apply(NightCommand::Warm, clock.wall);
    clock.wall = Clock::at(23, 0)?.wall + TimeDelta::days(1);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    clock.wall = Clock::at(7, 0)?.wall + TimeDelta::days(2);
    let largest = clock.run(&mut light, &config, SECOND)?;
    assert_eq!(
        (light.mode(), light.kelvin(), largest),
        (NightMode::Schedule, 4500, 0)
    );

    // A pause whose morning was slept through ends by its age.
    let mut light = NightLight::default();
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    let _ = light.apply(NightCommand::Pause, clock.wall);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    clock.wall += TimeDelta::hours(48);
    let _ = clock.run(&mut light, &config, SECOND)?;
    assert_eq!(light.mode(), NightMode::Schedule);
    Ok(())
}

#[test]
fn the_setting_decides_when_it_is_changed() -> TestResult {
    let mut config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    let _ = light.apply(NightCommand::Off, clock.wall);
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(light.kelvin(), 6500);
    // Another setting changing leaves the command alone.
    config.night_light.transition_minutes = 10;
    let _ = clock.run(&mut light, &config, SECOND)?;
    assert_eq!(light.mode(), NightMode::Paused);
    // Switching it off and on in the file does not.
    config.night_light.enabled = false;
    let _ = clock.run(&mut light, &config, SECOND)?;
    config.night_light.enabled = true;
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Schedule, 4500));
    config.night_light.enabled = false;
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!((light.mode(), light.kelvin()), (NightMode::Off, 6500));
    Ok(())
}

#[test]
fn a_dark_screen_is_not_faded() -> TestResult {
    let config = config();
    let mut light = NightLight::default();
    let mut clock = Clock::at(17, 0)?;
    let _ = clock.tick(&mut light, &config);
    clock.wall = Clock::at(22, 0)?.wall;
    clock.steady += SECOND;
    assert!(light.tick(&config, clock.wall, clock.steady, true));
    assert_eq!((light.kelvin(), light.fading()), (4500, false));
    Ok(())
}

#[test]
fn the_trigger_file_is_served_and_the_status_written() -> TestResult {
    let dir = dir("files")?;
    let config = config();
    let mut light = NightLight::default();
    light.enable_files(&dir, &config);
    light.set_means(NightMeans::Gamma);
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    let status = read_status(&dir)?.ok_or("no status")?;
    assert_eq!(
        status,
        NightStatus {
            mode: NightMode::Schedule,
            resumes: NightMode::Schedule,
            night: true,
            kelvin: 4500,
            target_kelvin: 4500,
            night_kelvin: 4500,
            means: NightMeans::Gamma,
            compositor_pid: Some(std::process::id()),
        }
    );

    write_trigger(&dir, NightCommand::Off)?;
    let _ = clock.run(&mut light, &config, Duration::from_millis(300))?;
    assert!(!trigger_path(&dir).exists());
    let status = read_status(&dir)?.ok_or("no status")?;
    assert_eq!(
        (status.mode, status.target_kelvin),
        (NightMode::Paused, 6500)
    );
    let _ = clock.run(&mut light, &config, Duration::from_secs(3))?;
    assert_eq!(read_status(&dir)?.ok_or("no status")?.kelvin, 6500);

    // Rubbish is removed and ignored.
    for rubbish in ["dawn\n".to_owned(), "x".repeat(500)] {
        std::fs::write(trigger_path(&dir), rubbish)?;
        let _ = clock.run(&mut light, &config, Duration::from_millis(300))?;
        assert!(!trigger_path(&dir).exists());
        assert_eq!(light.mode(), NightMode::Paused);
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn a_reload_keeps_the_mode_and_a_logout_does_not() -> TestResult {
    let dir = dir("handover")?;
    let config = config();
    let clock = Clock::at(23, 0)?;
    let mut old = NightLight::default();
    old.enable_files(&dir, &config);
    let _ = old.apply(NightCommand::Pause, clock.wall);
    let _ = clock.tick(&mut old, &config);

    // A compositor that just starts next to a live one's status does not take it.
    let mut other = NightLight::default();
    other.enable_files(&dir, &config);
    assert_eq!(other.mode(), NightMode::Schedule);

    old.hand_over(&config);
    drop(old);
    let mut next = NightLight::default();
    next.enable_files(&dir, &config);
    assert_eq!(next.mode(), NightMode::Paused);
    // Its first tick does not let the setting win, and shows the paused screen unfaded.
    assert!(!clock.tick(&mut next, &config));
    assert_eq!(
        (next.mode(), next.kelvin(), next.fading()),
        (NightMode::Paused, 6500, false)
    );
    assert_eq!(
        read_status(&dir)?.ok_or("no status")?.compositor_pid,
        Some(std::process::id())
    );

    next.end_session();
    assert!(!status_path(&dir).exists());
    let mut login = NightLight::default();
    login.enable_files(&dir, &config);
    assert_eq!(login.mode(), NightMode::Schedule);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn the_command_line_asks_the_compositor_and_reports() -> TestResult {
    let dir = dir("cli")?;
    let args = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let brief = Duration::from_millis(60);

    assert_eq!(run_cli(&args(&["--help"]), &dir, brief).text, CLI_USAGE);
    for cmd in NightCommand::ALL {
        assert!(
            CLI_USAGE.contains(&format!("  {} ", cmd.as_str())),
            "{cmd:?}"
        );
    }
    assert!(CLI_USAGE.contains("Super+Shift+N"));
    let unknown = run_cli(&args(&["dawn"]), &dir, brief);
    assert_eq!(unknown.exit_code, 2);
    assert!(
        unknown
            .text
            .starts_with("error: unknown command \"dawn\"\n")
    );
    assert_eq!(run_cli(&args(&["on", "off"]), &dir, brief).exit_code, 2);
    assert!(!trigger_path(&dir).exists(), "nothing was asked for");

    // No compositor: says so, and leaves no request behind for the next one.
    let nobody = run_cli(&args(&[]), &dir, brief);
    assert_eq!(
        (
            nobody.exit_code,
            nobody.text.contains("is Trellis running?")
        ),
        (1, true)
    );
    let unheard = run_cli(&args(&["on"]), &dir, brief);
    assert_eq!(unheard.exit_code, 1);
    assert!(unheard.text.contains("did not pick up the request"));
    assert!(!trigger_path(&dir).exists());

    // With one: the answer is the status after the command.
    let config = config();
    let mut light = NightLight::default();
    light.enable_files(&dir, &config);
    let mut clock = Clock::at(23, 0)?;
    let _ = clock.tick(&mut light, &config);
    let shown = run_cli(&args(&["status"]), &dir, brief);
    assert_eq!(shown.exit_code, 0);
    assert!(
        shown
            .text
            .starts_with("Night light is on: it is night, 4500 K.\n")
    );
    let asked = {
        let dir = dir.clone();
        std::thread::spawn(move || run_cli(&args(&["pause"]), &dir, Duration::from_secs(20)))
    };
    while !asked.is_finished() {
        let _ = clock.run(&mut light, &config, Duration::from_millis(160))?;
        std::thread::sleep(Duration::from_millis(5));
    }
    let answer = asked.join().map_err(|_| "the command panicked")?;
    assert_eq!(answer.exit_code, 0, "{}", answer.text);
    assert!(
        answer
            .text
            .starts_with("Night light is paused until the next morning.\n")
    );
    assert_eq!(light.mode(), NightMode::Paused);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
