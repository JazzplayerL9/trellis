//! Sunset on the headless compositor, with a clock the test sets: the wallpaper fades, the
//! focused border changes color halfway, and afterwards nothing asks for another frame.

mod scene_support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta, TimeZone as _, Utc};
use scene_support::{OUT_H, OUT_W, RED, Scene, TestResult, check, runtime_dir};
use trellis_proto::config::RgbaColor;
use trellis_proto::stay_awake::{AwakeCommand, StayAwakeLevel};
use trellis_proto::{AiStatusState, PrivacyState, TrellisConfig};

const DAY: RgbaColor = rgb(0x7e, 0xa8, 0x7b);
const NIGHT: RgbaColor = rgb(0xf5, 0xa8, 0x55);

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor { r, g, b, a: 255 }
}

/// Seven in the evening, local time, and `secs` later.
fn sunset(secs: i64) -> Result<DateTime<Utc>, &'static str> {
    let at = Local.with_ymd_and_hms(2026, 12, 23, 19, 0, 0).single();
    Ok(at.ok_or("no such time")?.to_utc() + TimeDelta::seconds(secs))
}

/// A one-color picture of the output's shape.
fn picture(path: &Path, gray: u8) -> TestResult {
    let (w, h) = (OUT_W / 80, OUT_H / 80);
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&vec![gray; usize::try_from(w * h)?])?;
    writer.finish()?;
    Ok(())
}

struct Evening {
    scene: Scene,
    pictures: PathBuf,
}

impl Drop for Evening {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.pictures);
    }
}

impl Evening {
    /// One focused window in the late afternoon, on a black picture that turns white at night.
    fn start(
        name: &str,
        change: impl Fn(&mut TrellisConfig),
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let pictures = runtime_dir(&format!("{name}-pictures"));
        std::fs::create_dir_all(&pictures)?;
        let (day, night) = (pictures.join("day.png"), pictures.join("night.png"));
        picture(&day, 0)?;
        picture(&night, 255)?;
        let mut config = TrellisConfig::default();
        config.bar.enabled = false;
        config.theme.border_gradient = false;
        config.theme.wallpaper = day.to_str().map(str::to_owned);
        config.theme.wallpaper_night = night.to_str().map(str::to_owned);
        config.theme.border_focused_night = Some("#f5a855".to_owned());
        config.theme.daylight.day_starts = Some("07:00".to_owned());
        config.theme.daylight.night_starts = Some("19:00".to_owned());
        change(&mut config);
        let scene = Scene::start(name, TrellisConfig::default())?;
        {
            let mut server = scene.server()?;
            server.state_mut().set_wall_clock(Some(sunset(-3600)?));
            server.state_mut().apply_config(config)?;
        }
        let mut evening = Self { scene, pictures };
        let win = evening.scene.open("only")?;
        evening.scene.answer(&win, RED)?;
        evening.wait_for_gray(0..=0)?;
        // Until the window has finished opening.
        std::thread::sleep(Duration::from_millis(400));
        Ok(evening)
    }

    fn set(&self, secs: i64) -> TestResult {
        let mut server = self.scene.server()?;
        server.state_mut().set_wall_clock(Some(sunset(secs)?));
        server.pump_once()?;
        drop(server);
        Ok(())
    }

    fn gray(&self) -> Result<u8, Box<dyn std::error::Error>> {
        let server = self.scene.server()?;
        let base = server
            .state()
            .base_frame(PrivacyState::default(), AiStatusState::default());
        drop(server);
        Ok(base.render().get_pixel(2, 2).ok_or("pixel")?.r)
    }

    /// The compositor's own pump does the work; this only looks.
    fn wait_for_gray(&self, wanted: std::ops::RangeInclusive<u8>) -> TestResult {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let gray = self.gray()?;
            if wanted.contains(&gray) {
                return Ok(());
            }
            check(
                Instant::now() < end,
                format!("backdrop is {gray}, not {wanted:?}"),
            )?;
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The left border of the window, halfway down.
    fn border(&self) -> Result<RgbaColor, Box<dyn std::error::Error>> {
        let frame = self.scene.geometry("only")?;
        let y = frame.y + i32::try_from(frame.height / 2)?;
        let fb = self.scene.frame()?;
        Ok(fb
            .get_pixel(u32::try_from(frame.x)?, u32::try_from(y)?)
            .ok_or("pixel")?)
    }

    /// Whether anything asks for a frame within the next while.
    fn asks_for_frames(&self) -> Result<bool, Box<dyn std::error::Error>> {
        let _ = self.scene.server()?.state_mut().take_surface_dirty();
        std::thread::sleep(Duration::from_millis(100));
        Ok(self.scene.server()?.state_mut().take_surface_dirty())
    }
}

#[test]
fn sunset_fades_the_wallpaper_and_switches_the_border() -> TestResult {
    let evening = Evening::start("night-fade", |_| ())?;
    check(evening.border()? == DAY, "day border before sunset")?;
    check(!evening.asks_for_frames()?, "idle in the afternoon")?;

    evening.set(15)?;
    evening.wait_for_gray(60..=66)?;
    check(evening.border()? == DAY, "day border early in the change")?;
    evening.set(45)?;
    evening.wait_for_gray(188..=194)?;
    check(
        evening.border()? == NIGHT,
        "night border late in the change",
    )?;
    check(!evening.asks_for_frames()?, "one step, one frame")?;
    evening.set(61)?;
    evening.wait_for_gray(255..=255)?;
    check(!evening.asks_for_frames()?, "idle at night")?;

    // The next morning, slept through: no fade, and the day's color again.
    evening.set(14 * 3600)?;
    evening.wait_for_gray(0..=0)?;
    check(evening.border()? == DAY, "day border in the morning")
}

#[test]
fn a_step_of_the_fade_asks_for_a_frame() -> TestResult {
    let evening = Evening::start("night-dirty", |_| ())?;
    evening.set(5)?;
    evening.wait_for_gray(18..=24)?;
    let _ = evening.scene.server()?.state_mut().take_surface_dirty();
    evening.set(20)?;
    evening.wait_for_gray(80..=88)?;
    let asked = evening.scene.server()?.state_mut().take_surface_dirty();
    check(asked, "a new picture must be drawn")?;
    let _ = evening.asks_for_frames()?;
    evening.set(29)?;
    evening.wait_for_gray(120..=126)?;
    let _ = evening.scene.server()?.state_mut().take_surface_dirty();
    // The color switch needs one too, even if the picture does not move.
    evening.set(30)?;
    let asked = evening.scene.server()?.state_mut().take_surface_dirty();
    check(asked, "the border must be drawn again")
}

#[test]
fn a_dark_screen_or_no_animations_skips_the_fade() -> TestResult {
    let evening = Evening::start("night-dark", |_| ())?;
    {
        let mut server = evening.scene.server()?;
        // A dark screen must not lock here: that would start the installed locker.
        server.freeze_spawns();
        server.enable_screen_power();
        server
            .state_mut()
            .apply_stay_awake(AwakeCommand::Set(StayAwakeLevel::Idle));
        server.state_mut().blank_screens();
        check(server.state().screens_dark(), "the screen is off")?;
    }
    evening.set(1)?;
    evening.wait_for_gray(255..=255)?;
    check(
        !evening.scene.server()?.state().is_session_locked(),
        "dark, not locked",
    )?;

    let evening = Evening::start("night-still", |config| config.theme.animations = false)?;
    evening.set(1)?;
    evening.wait_for_gray(255..=255)
}

#[test]
fn a_config_change_applies_at_once() -> TestResult {
    let evening = Evening::start("night-config", |_| ())?;
    evening.set(3 * 3600)?;
    evening.wait_for_gray(255..=255)?;
    // It is no longer night at ten in the evening.
    let mut config = evening.scene.server()?.state().core.config().clone();
    config.theme.daylight.night_starts = Some("23:00".to_owned());
    {
        let mut server = evening.scene.server()?;
        server.state_mut().apply_config(config)?;
        server.pump_once()?;
    }
    evening.wait_for_gray(0..=0)?;
    check(evening.border()? == DAY, "day border")
}
