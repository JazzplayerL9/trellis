//! The night light on the headless compositor, with clocks the test sets: the pump runs it,
//! `Super+Shift+N` and a saved setting are faded, a reload keeps a pause and a logout does not.
//! What reaches a real display is not covered here: that needs hardware.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeZone as _, Utc};
use trellis_comp::actions::{ActionOutcome, KeyModifiers, KeySymbol};
use trellis_comp::night_light::{read_status, write_trigger};
use trellis_comp::wayland_headless::HeadlessWaylandServer;
use trellis_proto::TrellisConfig;
use trellis_proto::night_light::{NightCommand, NightMeans, NightMode, status_path};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn runtime_dir(name: &str) -> std::io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("tn-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn evening(hour: u32) -> Result<DateTime<Utc>, &'static str> {
    let at = Local.with_ymd_and_hms(2026, 12, 23, hour, 0, 0).single();
    Ok(at.ok_or("no such time")?.to_utc())
}

fn config() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.bar.enabled = false;
    config.night_light.enabled = true;
    config.theme.daylight.day_starts = Some("07:00".to_owned());
    config.theme.daylight.night_starts = Some("19:00".to_owned());
    config
}

/// A server at ten in the evening whose steady clock the test moves.
struct Night {
    server: HeadlessWaylandServer,
    steady: Instant,
}

impl Night {
    fn start(
        dir: &std::path::Path,
        config: TrellisConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut server = HeadlessWaylandServer::bind_in_dir(dir, "wl-night", config, 64, 64)?;
        let steady = Instant::now();
        server.state_mut().set_wall_clock(Some(evening(22)?));
        server.state_mut().set_motion_clock(Some(steady));
        Ok(Self { server, steady })
    }

    /// Pumps every 16 ms for `time`; returns the largest change of the temperature in a pump.
    fn run(&mut self, time: Duration) -> Result<u16, Box<dyn std::error::Error>> {
        let mut largest = 0;
        let mut passed = Duration::ZERO;
        while passed < time {
            let before = self.kelvin();
            passed += Duration::from_millis(16);
            self.server
                .state_mut()
                .set_motion_clock(Some(self.steady + passed));
            self.server.pump_once()?;
            largest = largest.max(self.kelvin().abs_diff(before));
        }
        self.steady += passed;
        Ok(largest)
    }

    fn kelvin(&self) -> u16 {
        self.server.state().night_light_kelvin()
    }
}

#[test]
fn off_by_default_the_pump_leaves_the_colour_alone() -> TestResult {
    let dir = runtime_dir("default")?;
    let mut night = Night::start(&dir, TrellisConfig::default())?;
    assert_eq!(night.run(Duration::from_secs(1))?, 0);
    assert_eq!(night.kelvin(), 6500);
    assert!(!night.server.state().night_light_fading());
    assert_eq!(night.server.state().night_light_mode(), NightMode::Off);
    drop(night);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn the_key_and_a_saved_setting_are_faded_and_then_all_is_still() -> TestResult {
    let dir = runtime_dir("fade")?;
    let mut night = Night::start(&dir, config())?;
    night.server.pump_once()?;
    assert_eq!(night.kelvin(), 4500, "warm from the first pump at night");
    assert!(!night.server.state().night_light_fading());

    // Super+Shift+N: off, over two seconds, one step of the display at a time.
    let outcome = night
        .server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('n'))?;
    assert_eq!(
        outcome,
        Some(ActionOutcome::NightLightRequested(NightCommand::Toggle))
    );
    assert_eq!(night.server.state().night_light_mode(), NightMode::Paused);
    assert_eq!(night.kelvin(), 4500, "not switched");
    let largest = night.run(Duration::from_millis(1000))?;
    assert!(night.server.state().night_light_fading());
    assert!(
        (5400..=5600).contains(&night.kelvin()),
        "{}",
        night.kelvin()
    );
    let rest = night.run(Duration::from_millis(1200))?;
    assert_eq!(largest.max(rest), 25);
    assert_eq!(night.kelvin(), 6500);
    assert!(!night.server.state().night_light_fading());
    assert_eq!(
        night.run(Duration::from_secs(2))?,
        0,
        "nothing moves afterwards"
    );

    // The key again: on, faded back.
    let _ = night
        .server
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('N'))?;
    assert_eq!(night.server.state().night_light_mode(), NightMode::Schedule);
    assert_eq!(night.run(Duration::from_millis(2200))?, 25);
    assert_eq!(night.kelvin(), 4500);

    // A hot-reloaded temperature is seen at the next pump and faded to.
    let mut warmer = config();
    warmer.night_light.temperature = 3500;
    night.server.state_mut().apply_config(warmer)?;
    let first = night.run(Duration::from_millis(32))?;
    assert!(night.server.state().night_light_fading());
    assert!(first <= 25);
    assert_eq!(night.run(Duration::from_millis(1100))?, 25);
    assert_eq!(night.kelvin(), 3500);
    assert!(!night.server.state().night_light_fading());
    drop(night);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn the_command_file_is_served_a_reload_keeps_a_pause_and_a_logout_forgets_it() -> TestResult {
    let dir = runtime_dir("session")?;
    let mut night = Night::start(&dir, config())?;
    night.server.enable_night_light(&dir, NightMeans::Gamma);
    night.server.pump_once()?;
    let status = read_status(&dir)?.ok_or("no status")?;
    assert_eq!(
        (status.mode, status.kelvin, status.means, status.night),
        (NightMode::Schedule, 4500, NightMeans::Gamma, true)
    );

    write_trigger(&dir, NightCommand::Pause)?;
    let _ = night.run(Duration::from_secs(3))?;
    let status = read_status(&dir)?.ok_or("no status")?;
    assert_eq!((status.mode, status.kelvin), (NightMode::Paused, 6500));

    night.server.hand_over_night_light();
    drop(night);
    let mut night = Night::start(&dir, config())?;
    night.server.enable_night_light(&dir, NightMeans::Gamma);
    assert_eq!(
        night.run(Duration::from_secs(1))?,
        0,
        "no flash after a reload"
    );
    assert_eq!(night.server.state().night_light_mode(), NightMode::Paused);
    assert_eq!(night.kelvin(), 6500);

    night.server.end_night_light();
    drop(night);
    assert!(!status_path(&dir).exists());
    let mut night = Night::start(&dir, config())?;
    night.server.enable_night_light(&dir, NightMeans::Gamma);
    night.server.pump_once()?;
    assert_eq!(night.server.state().night_light_mode(), NightMode::Schedule);
    assert_eq!(night.kelvin(), 4500);
    drop(night);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
