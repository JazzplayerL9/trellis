//! The backdrop's timeline: loading, fading, settling, failing.

use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use trellis_proto::daylight::Schedule;

use super::super::tests::{TestResult, png_bytes, rgb, temp};
use super::*;

/// Sunset at 19:00 UTC; the light `secs` after it.
fn sunset(secs: i64) -> Result<Daylight, &'static str> {
    let time = |h| NaiveTime::from_hms_opt(h, 0, 0).ok_or("time");
    let times = Schedule::Times {
        day: time(7)?,
        night: time(19)?,
    };
    let at = DateTime::from_timestamp(1_700_000_000, 0)
        .ok_or("timestamp")?
        .date_naive()
        .and_time(time(19)?)
        .and_utc();
    Ok(times.at(at + TimeDelta::seconds(secs), &Utc))
}

struct Rig {
    backdrop: Backdrop,
    theme: ThemeConfig,
    files: Vec<std::path::PathBuf>,
    now: Instant,
}

const SIZE: (u32, u32) = (8, 2);

impl Drop for Rig {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn solid(color: [u8; 3]) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, SIZE.0, SIZE.1);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header()?;
    writer.write_image_data(&color.repeat(16))?;
    writer.finish()?;
    Ok(out)
}

impl Rig {
    /// A black day and a white night.
    fn new(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let (day, night) = (
            temp(&format!("{name}-d.png")),
            temp(&format!("{name}-n.png")),
        );
        std::fs::write(&day, solid([0; 3])?)?;
        std::fs::write(&night, solid([255; 3])?)?;
        Ok(Self {
            backdrop: Backdrop::default(),
            theme: ThemeConfig {
                wallpaper: day.to_str().map(str::to_owned),
                wallpaper_night: night.to_str().map(str::to_owned),
                ..ThemeConfig::default()
            },
            files: vec![day, night],
            now: Instant::now(),
        })
    }

    fn tick(&self, light: Daylight, settle: bool) -> bool {
        self.backdrop
            .tick(SIZE, &self.theme, light, settle, self.now)
    }

    /// Ticks until nothing is being worked on (or a fade waits for a later time).
    fn settle(&self, light: Daylight, settle: bool) -> Result<u32, String> {
        let mut changes = 0;
        for _ in 0..4000 {
            changes += u32::from(self.tick(light, settle));
            let cache = self.backdrop.cache.lock().map_err(|e| e.to_string())?;
            let idle = match cache.as_ref().map(|c| &c.job) {
                Some(Some(Job::Fade(fade))) => !fade.waiting,
                Some(Some(Job::Load(..))) => false,
                _ => true,
            };
            drop(cache);
            if idle {
                return Ok(changes);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("the wallpaper thread never answered".to_owned())
    }

    fn gray(&self, light: Daylight) -> Option<u8> {
        let frame = self.backdrop.frame(SIZE.0, SIZE.1, &self.theme, light);
        frame.get_pixel(3, 1).map(|p| p.r)
    }
}

#[test]
fn a_wallpaper_replaces_the_gradient_when_ready() -> TestResult {
    let path = temp("ready.png");
    std::fs::write(&path, png_bytes(8, png::ColorType::Rgb)?)?;
    let mut rig = Rig::new("ready")?;
    rig.theme.wallpaper = path.to_str().map(str::to_owned);
    rig.theme.wallpaper_night = None;
    rig.files.push(path);
    let frame = |rig: &Rig| rig.backdrop.frame(8, 2, &rig.theme, Daylight::DAY);
    let first = frame(&rig);
    assert_eq!(first.as_rgba(), gradient(8, 2, &rig.theme).as_rgba());
    assert_eq!(rig.settle(Daylight::DAY, false)?, 1);
    let picture = frame(&rig);
    assert_eq!(picture.get_pixel(0, 0), Some(rgb(255, 0, 0)));
    // Loaded once: nothing more to report or do.
    assert!(!rig.tick(Daylight::DAY, false) && !rig.backdrop.is_working());
    assert!(Arc::ptr_eq(&picture, &frame(&rig)));
    // With no night picture, sunset changes nothing.
    assert_eq!(rig.settle(sunset(30)?, false)?, 0);
    assert!(Arc::ptr_eq(&picture, &frame(&rig)));
    Ok(())
}

#[test]
fn a_gradient_is_made_once_and_again_when_something_changes() {
    let backdrop = Backdrop::default();
    let mut theme = ThemeConfig::default();
    let frame = |h, theme: &ThemeConfig| backdrop.frame(64, h, theme, Daylight::DAY);
    let first = frame(40, &theme);
    assert!(Arc::ptr_eq(&first, &frame(40, &theme)));
    assert!(!Arc::ptr_eq(&first, &frame(41, &theme)));
    let before = frame(40, &theme);
    theme.accent = "#ff0000".to_owned();
    let red = frame(40, &theme);
    assert_ne!(before.as_rgba(), red.as_rgba());
    // Neither unrelated keys nor the night's repaint the day.
    theme.border_px = 7;
    theme.accent_night = Some("#0000ff".to_owned());
    assert!(Arc::ptr_eq(&red, &frame(40, &theme)));
}

#[test]
fn sunset_fades_in_small_steps_and_ends_in_the_night_picture() -> TestResult {
    let rig = Rig::new("fade")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    assert_eq!(rig.gray(Daylight::DAY), Some(0));
    let mut last = 0;
    for secs in 0..60 {
        let light = sunset(secs)?;
        let changes = rig.settle(light, false)?;
        assert!(changes <= 1, "{changes} frames at {secs} s");
        let gray = rig.gray(light).ok_or("pixel")?;
        let expected = u8::try_from(secs * 255 / 60)?;
        assert!(gray.abs_diff(expected) <= 2, "{gray} at {secs} s");
        assert!(gray >= last, "went back at {secs} s");
        last = gray;
    }
    // The same moment again draws nothing.
    assert_eq!(rig.settle(sunset(59)?, false)?, 0);
    let light = sunset(61)?;
    assert_eq!(rig.settle(light, false)?, 1);
    assert_eq!(rig.gray(light), Some(255));
    assert!(
        !rig.backdrop.is_working(),
        "the thread and the day picture stay"
    );
    assert_eq!(rig.settle(sunset(3600)?, false)?, 0);
    // And back in the morning.
    let sunrise = sunset(12 * 3600 + 30)?;
    assert!(!sunrise.is_night());
    let _ = rig.settle(sunrise, false)?;
    assert!(rig.gray(sunrise).is_some_and(|g| (120..=135).contains(&g)));
    Ok(())
}

#[test]
fn only_the_picture_on_screen_is_kept() -> TestResult {
    let rig = Rig::new("memory")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    let day = Arc::downgrade(
        &rig.backdrop
            .frame(SIZE.0, SIZE.1, &rig.theme, Daylight::DAY),
    );
    let _ = rig.settle(sunset(20)?, false)?;
    let mixed = Arc::downgrade(&rig.backdrop.frame(SIZE.0, SIZE.1, &rig.theme, sunset(20)?));
    assert!(day.upgrade().is_some(), "needed for the rest of the fade");
    let _ = rig.settle(sunset(70)?, false)?;
    // The thread drops its pictures as it ends.
    let gone = (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(2));
        day.upgrade().is_none() && mixed.upgrade().is_none()
    });
    assert!(gone, "still in memory after the fade");
    Ok(())
}

#[test]
fn nobody_watching_or_a_missed_sunset_means_no_fade() -> TestResult {
    // Locked or dark: the night picture at once, even in the middle of a fade.
    let rig = Rig::new("settle")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    let _ = rig.settle(sunset(10)?, false)?;
    assert!(rig.gray(sunset(10)?).is_some_and(|g| g < 60));
    let _ = rig.settle(sunset(11)?, true)?;
    assert_eq!(rig.gray(sunset(11)?), Some(255));
    // Unlocked again within the minute: it does not jump back.
    assert_eq!(rig.settle(sunset(20)?, false)?, 0);

    // Resumed hours later, or the clock was changed.
    let rig = Rig::new("resume")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    assert_eq!(rig.settle(sunset(9000)?, false)?, 1);
    assert_eq!(rig.gray(sunset(9000)?), Some(255));
    // Logged in during the change: the new picture, not the old one first.
    let rig = Rig::new("login")?;
    let _ = rig.settle(sunset(30)?, false)?;
    assert_eq!(rig.gray(sunset(30)?), Some(255));
    Ok(())
}

#[test]
fn a_clock_set_back_during_the_fade_returns_to_the_day() -> TestResult {
    let rig = Rig::new("back")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    let _ = rig.settle(sunset(30)?, false)?;
    let changes = rig.settle(sunset(-600)?, false)?;
    assert_eq!(changes, 1, "straight back, not by way of the night");
    assert_eq!(rig.gray(sunset(-600)?), Some(0));
    assert!(!rig.backdrop.is_working());
    Ok(())
}

#[test]
fn a_missing_file_keeps_what_is_shown_and_is_tried_again() -> TestResult {
    let mut rig = Rig::new("missing")?;
    let night = rig.files.get(1).cloned().ok_or("night")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    std::fs::remove_file(&night)?;
    let light = sunset(5)?;
    assert_eq!(rig.settle(light, false)?, 0);
    assert_eq!(rig.gray(light), Some(0), "the day picture stays");
    std::fs::write(&night, solid([255; 3])?)?;
    // Not at every tick, but after a minute.
    rig.now += RETRY.saturating_sub(Duration::from_secs(1));
    let light = sunset(600)?;
    assert!(!rig.tick(light, false) && !rig.backdrop.is_working());
    rig.now += Duration::from_secs(1);
    assert_eq!(rig.settle(light, false)?, 1);
    assert_eq!(rig.gray(light), Some(255));
    Ok(())
}

#[test]
fn a_new_config_keeps_the_old_picture_until_the_new_one_is_ready() -> TestResult {
    let mut rig = Rig::new("config")?;
    let _ = rig.settle(Daylight::DAY, false)?;
    let shown = |rig: &Rig| {
        rig.backdrop
            .frame(SIZE.0, SIZE.1, &rig.theme, Daylight::DAY)
    };
    // Another day picture: no gradient in between.
    let before = shown(&rig);
    rig.theme.wallpaper = rig.theme.wallpaper_night.take();
    assert!(Arc::ptr_eq(&before, &shown(&rig)));
    let _ = rig.settle(Daylight::DAY, false)?;
    assert_eq!(rig.gray(Daylight::DAY), Some(255));
    // No picture any more: the gradient at once.
    rig.theme.wallpaper = None;
    assert_eq!(
        shown(&rig).as_rgba(),
        gradient(SIZE.0, SIZE.1, &rig.theme).as_rgba()
    );
    Ok(())
}

#[test]
fn a_blend_is_exact_at_both_ends_and_reuses_only_free_pictures() {
    let (a, b) = (
        Framebuffer::new(5, 3, rgb(0, 100, 255)),
        Framebuffer::new(5, 3, rgb(255, 101, 0)),
    );
    let mut spare = Vec::new();
    let first = mixed(&mut spare, &a, &b, 0);
    assert_eq!(first.as_rgba(), a.as_rgba());
    let second = mixed(&mut spare, &a, &b, STEPS);
    assert_eq!(second.as_rgba(), b.as_rgba());
    assert_eq!(
        first.as_rgba(),
        a.as_rgba(),
        "still shown, so not overwritten"
    );
    drop(first);
    let third = mixed(&mut spare, &a, &b, STEPS / 2);
    assert_eq!(third.get_pixel(4, 2), Some(rgb(128, 101, 128)));
    assert_eq!(spare.len(), 2);
}
