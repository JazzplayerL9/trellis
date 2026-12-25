//! End-to-end tests of the power button as the `--drm` backend presses it
//! ([`trellis_comp::HeadlessWaylandServer::handle_power_key`]), and of the menu it opens on
//! screens that are not just an empty desktop: under a window that covers everything, and while
//! the display changes.
//!
//! Trellis has one logical output; every connected monitor shows the same picture, sized for the
//! primary one. Plugging a monitor in or out therefore reaches the menu as a new output size and
//! scale, which is what is tested here.

mod power_support;

use std::thread;
use std::time::{Duration, Instant};

use trellis_comp::headless_render::Framebuffer;
use trellis_comp::power_button::{RESUME_GRACE, SAME_PRESS};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::config::RgbaColor;
use trellis_proto::power_menu::PowerAction;
use trellis_proto::{Rect, TrellisConfig};

use power_support::{
    DOWN, ENTER, ESCAPE, Editor, Harness, SCREEN_H, SCREEN_W, TestResult, wait_until,
};

const KEY_POWER: u32 = 116;
/// The color of the window that covers the screen, and of a screen without one.
const RED: RgbaColor = RgbaColor {
    r: 255,
    g: 0,
    b: 0,
    a: 255,
};

/// Presses the button at made-up times, each press well after the one before.
struct Button {
    now: Instant,
}

impl Button {
    fn new() -> Self {
        Self {
            now: Instant::now(),
        }
    }

    fn press(&mut self, h: &Harness, displays_off: bool) -> TestResult {
        self.now += SAME_PRESS * 2;
        let mut srv = h.server()?;
        srv.handle_power_key(true, displays_off, self.now);
        srv.handle_power_key(false, displays_off, self.now);
        drop(srv);
        Ok(())
    }
}

/// The part of the screen that is not [`RED`], and how much of that rectangle is red after all.
fn not_red(h: &Harness, width: u32, height: u32) -> TestResult<Option<(Rect, usize)>> {
    let mut fb = Framebuffer::new(width, height, RED);
    h.server()?.state().composite_shm_windows_only(&mut fb);
    let other: Vec<(u32, u32)> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| fb.get_pixel(x, y) != Some(RED))
        .collect();
    let columns = || other.iter().map(|p| p.0);
    let rows = || other.iter().map(|p| p.1);
    let (Some(left), Some(right)) = (columns().min(), columns().max()) else {
        return Ok(None);
    };
    let (Some(top), Some(bottom)) = (rows().min(), rows().max()) else {
        return Ok(None);
    };
    let rect = Rect {
        x: i32::try_from(left)?,
        y: i32::try_from(top)?,
        width: right - left + 1,
        height: bottom - top + 1,
    };
    let area = usize::try_from(rect.width * rect.height)?;
    Ok(Some((rect, area - other.len())))
}

/// Whether the menu lies whole and in the middle of a screen of this size, at `scale`.
fn menu_is_centered(h: &Harness, width: u32, height: u32, scale: u32) -> TestResult<bool> {
    let drawn = {
        let srv = h.server()?;
        srv.power_menu_buffer().map(|b| (b.width, b.height))
    };
    let Some((rect, _)) = not_red(h, width, height)? else {
        return Ok(false);
    };
    let near = |a: u32, b: u32| a.abs_diff(b) <= 2 * scale;
    let (x, y) = (u32::try_from(rect.x)?, u32::try_from(rect.y)?);
    // Corners may be see-through, so the drawn part can be a little smaller than the buffer.
    Ok(
        drawn.is_some_and(|(w, h)| near(w, rect.width) && near(h, rect.height))
            && near(x * 2 + rect.width, width)
            && near(y * 2 + rect.height, height),
    )
}

#[test]
fn a_press_opens_the_menu_once_and_never_runs_anything() -> TestResult {
    let h = Harness::start("press")?;
    let mut button = Button::new();
    button.press(&h, false)?;
    assert!(wait_until(|| h.on_screen()), "the menu never appeared");
    for _ in 0..3 {
        button.press(&h, false)?;
        thread::sleep(Duration::from_millis(100));
    }
    assert!(h.is_open());
    h.tap(ESCAPE)?;
    assert!(wait_until(|| !h.is_open()));
    // The same press, reported by a second device after the menu closed.
    h.server()?.handle_power_key(true, false, button.now);
    assert!(!h.is_open());
    assert!(!h.lock_was_asked());
    assert!(h.no_calls_for(Duration::from_millis(200)));
    Ok(())
}

#[test]
fn a_dark_screen_and_a_machine_that_just_woke_only_light_up() -> TestResult {
    let h = Harness::start("dark")?;
    let mut button = Button::new();
    // With stay-awake on, a dark screen wakes unlocked.
    h.server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('a'))?;
    h.server()?.state_mut().blank_screens();
    assert!(h.server()?.state().screens_dark());
    button.press(&h, false)?;
    assert!(!h.server()?.state().screens_dark(), "the press lights it");
    assert!(!h.is_open());

    // Lit again by the policy, but the displays are not on yet.
    button.press(&h, true)?;
    assert!(!h.is_open());

    h.server()?.state_mut().blank_screens();
    h.server()?.machine_woke(button.now);
    assert!(!h.server()?.state().screens_dark(), "waking lights it too");
    button.press(&h, false)?;
    assert!(!h.is_open(), "that press woke the machine");
    button.now += RESUME_GRACE;
    button.press(&h, false)?;
    assert!(h.is_open(), "a later one is an ordinary press");
    Ok(())
}

#[test]
fn a_dark_screen_that_must_lock_first_does_so_without_a_menu() -> TestResult {
    let h = Harness::start("mustlock")?;
    let mut button = Button::new();
    h.server()?.state_mut().blank_screens();
    button.press(&h, false)?;
    assert!(wait_until(|| h.lock_was_asked()), "it locks");
    button.press(&h, false)?;
    assert!(h.server()?.state().screens_dark(), "dark until then");
    assert!(!h.is_open());
    let locker = h.lock()?;
    assert!(wait_until(|| h
        .srv
        .lock()
        .is_ok_and(|srv| !srv.state().screens_dark())));
    assert!(!h.is_open());
    h.unlock(locker)
}

#[test]
fn on_the_lock_screen_it_only_turns_the_screen_off_and_on() -> TestResult {
    let h = Harness::start("lockscreen")?;
    let mut button = Button::new();
    let locker = h.lock()?;
    for dark in [true, false, true, false] {
        button.press(&h, false)?;
        assert_eq!(h.server()?.state().screens_dark(), dark);
        assert!(!h.is_open());
        assert!(h.server()?.state().is_session_locked());
    }
    h.unlock(locker)?;
    assert!(h.no_calls_for(Duration::from_millis(200)));
    Ok(())
}

#[test]
fn the_config_decides_whose_button_it_is() -> TestResult {
    let h = Harness::start("config")?;
    assert!(h.server()?.handles_power_key(KEY_POWER));
    assert!(!h.server()?.handles_power_key(ENTER));
    let mut config = TrellisConfig::default();
    config.input.power_button_menu = false;
    h.server()?.state_mut().apply_config(config)?;
    assert!(!h.server()?.handles_power_key(KEY_POWER), "logind's again");
    // Super+Escape still opens the menu.
    h.open()?;
    Ok(())
}

#[test]
fn the_menu_shows_and_works_over_a_window_that_covers_the_screen() -> TestResult {
    let h = Harness::start("covered")?;
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.bar.enabled = false;
    config.tiling.inner_gap_px = 0;
    config.tiling.outer_gap_px = 0;
    h.server()?.state_mut().apply_config(config)?;
    let mut game = Editor::open(&h)?;
    game.fill_screen(&h, 0xFFFF_0000)?;
    // On a black screen: every pixel is the window's.
    let mut black = Framebuffer::new(
        SCREEN_W,
        SCREEN_H,
        RgbaColor {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        },
    );
    h.server()?.state().composite_shm_windows_only(&mut black);
    let covered = (0..SCREEN_H)
        .flat_map(|y| (0..SCREEN_W).map(move |x| (x, y)))
        .all(|(x, y)| black.get_pixel(x, y) == Some(RED));
    assert!(covered, "the window must cover the screen for this test");
    assert!(not_red(&h, SCREEN_W, SCREEN_H)?.is_none());

    Button::new().press(&h, false)?;
    assert!(wait_until(|| h.on_screen()), "the menu never appeared");
    thread::sleep(Duration::from_millis(100));
    assert!(menu_is_centered(&h, SCREEN_W, SCREEN_H, 1)?);
    let (rect, holes) = not_red(&h, SCREEN_W, SCREEN_H)?.ok_or("the window hides the menu")?;
    let area = usize::try_from(rect.width * rect.height)?;
    assert!(
        holes * 50 < area,
        "the window shows through: {holes} of {area}"
    );

    // It has the keyboard, although the window had it.
    h.pick_and_be_asked(PowerAction::ShutDown)?;
    h.tap(DOWN)?;
    h.tap(ENTER)?;
    assert!(wait_until(|| h.logind.power_calls() == ["PowerOff"]));
    assert!(wait_until(|| !h.is_open()));
    game.stays()?;
    assert!(not_red(&h, SCREEN_W, SCREEN_H)?.is_none(), "it is gone");
    Ok(())
}

#[test]
fn the_menu_survives_a_monitor_coming_and_going() -> TestResult {
    let h = Harness::start("monitors")?;
    Button::new().press(&h, false)?;
    assert!(wait_until(|| h.on_screen()), "the menu never appeared");
    for (width, height, scale) in [(3000, 2000, 2), (1920, 1080, 1), (800, 600, 1)] {
        assert!(
            h.server()?
                .state_mut()
                .resize_output_scaled(width, height, scale)
        );
        let centered = || menu_is_centered(&h, width, height, scale).unwrap_or(false);
        assert!(wait_until(centered), "lost on {width}x{height} at {scale}");
        assert!(h.is_open());
    }
    // It still listens, and still starts on Lock.
    h.tap(ENTER)?;
    assert!(wait_until(|| h.lock_was_asked()));
    assert!(wait_until(|| !h.is_open()));
    assert!(h.no_calls_for(Duration::from_millis(200)));
    Ok(())
}
