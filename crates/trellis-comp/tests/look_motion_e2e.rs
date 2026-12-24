//! Window animations end to end: a real client, the CPU compositor and a clock the test moves.
//!
//! The counterpart of `layout_transaction_e2e.rs` with animations on. What must hold:
//! - the frame a change starts from is the frame that was on screen (no jump, no blank);
//! - the frame it ends in is pixel for pixel the one drawn with animations off;
//! - once it has ended, nothing asks for another frame;
//! - pointer input goes to where windows will be, from the first moment;
//! - the session lock and Privacy Blackout drop every animation and snapshot at once.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{
    BLUE, GREEN, OUT_H, OUT_W, RED, SENTINEL, Scene, TestResult, check, expect_absent, wrong_pixels,
};
use smithay::backend::input::ButtonState;
use trellis_comp::headless_render::Framebuffer;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{Rect, TrellisConfig};

const LENGTH: Duration = Duration::from_millis(160);
const LEFT_BUTTON: u32 = 0x110;

/// A scene whose animation clock stands at the returned instant.
fn animated(name: &str) -> Result<(Scene, Instant), Box<dyn std::error::Error>> {
    let scene = Scene::start(name, TrellisConfig::default())?;
    let start = Instant::now();
    scene.server()?.state_mut().set_motion_clock(Some(start));
    Ok((scene, start))
}

/// Moves the animation clock and lets the server tick.
fn set_time(scene: &Scene, now: Instant) -> TestResult {
    let mut server = scene.server()?;
    server.state_mut().set_motion_clock(Some(now));
    server.pump_once()?;
    drop(server);
    Ok(())
}

/// Lets everything running end, so the next change starts from rest. Returns the new time.
fn settle(scene: &Scene, now: Instant) -> Result<Instant, Box<dyn std::error::Error>> {
    let mut now = now;
    // Something that starts on one tick can end on a later one.
    for _ in 0..3 {
        now += LENGTH;
        set_time(scene, now)?;
    }
    check(!active(scene)?, "animations did not settle")?;
    Ok(now)
}

fn active(scene: &Scene) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(scene.server()?.state().motion_active())
}

/// Pixels of `rect` showing the bare framebuffer (nothing drawn there).
fn bare_pixels(fb: &Framebuffer, rect: Rect) -> Result<u32, Box<dyn std::error::Error>> {
    let argb = u32::from_le_bytes([SENTINEL.b, SENTINEL.g, SENTINEL.r, SENTINEL.a]);
    let (wrong, _) = wrong_pixels(fb, rect, argb)?;
    Ok(rect.width * rect.height - wrong)
}

/// `rect` without its border and rounded corners.
fn middle(rect: Rect) -> Rect {
    trellis_comp::look::shape::shrink(rect, 12)
}

fn same(a: &Framebuffer, b: &Framebuffer, what: &str) -> TestResult {
    let differing = a
        .as_rgba()
        .iter()
        .zip(b.as_rgba())
        .filter(|(a, b)| a != b)
        .count();
    check(differing == 0, format!("{what}: {differing} bytes differ"))
}

/// Closes the right window of two; the left one answers its new size in green. Returns the
/// animation time, at which the closing animations start.
fn close_right(scene: &mut Scene, start: Instant) -> Result<Instant, Box<dyn std::error::Error>> {
    let (left, right) = scene.two_tiled_plain()?;
    let now = settle(scene, start)?;
    scene.close(&right)?;
    scene.answer(&left, GREEN)?;
    Ok(now)
}

#[test]
fn closing_starts_from_the_old_frame_and_never_shows_a_hole_at_first() -> TestResult {
    let (mut scene, start) = animated("motion-close")?;
    let (left, right) = scene.two_tiled_plain()?;
    let start = settle(&scene, start)?;
    let (left_old, right_old) = (scene.geometry("left")?, scene.geometry("right")?);

    scene.close(&right)?;
    check(
        scene.pending()? && !active(&scene)?,
        "must wait for the neighbour",
    )?;
    scene.answer(&left, RED)?;
    check(!scene.pending()?, "the answer must commit")?;
    check(active(&scene)?, "nothing animates")?;
    let first = scene.frame()?;
    for (rect, argb) in [(left_old, RED), (right_old, BLUE)] {
        let (wrong, at) = wrong_pixels(&first, middle(rect), argb)?;
        check(wrong == 0, format!("first frame: {wrong} wrong, {at:?}"))?;
    }

    // Halfway: the neighbour has grown over most of the way, not all of it.
    set_time(&scene, start + LENGTH / 2)?;
    let mid = scene.frame()?;
    let grown = scene.geometry("left")?;
    let (missing, _) = wrong_pixels(&mid, middle(grown), RED)?;
    check(missing > 0, "already at its final size halfway")?;
    let old_end = middle(right_old);
    let beside = Rect {
        width: 40,
        ..old_end
    };
    check(
        bare_pixels(&mid, beside)? == 0,
        "a hole beside the neighbour",
    )
}

/// Ends in exactly the frame drawn without animations, and then asks for no more frames.
#[test]
fn an_animation_ends_in_the_still_frame_and_then_draws_nothing() -> TestResult {
    let mut still_config = TrellisConfig::default();
    still_config.theme.animations = false;
    let mut still = Scene::start("motion-still", still_config)?;
    let _ = close_right(&mut still, Instant::now())?;
    let expected = still.frame()?;
    check(!active(&still)?, "animations are off")?;

    let (mut scene, start) = animated("motion-end")?;
    let now = close_right(&mut scene, start)?;
    check(active(&scene)?, "nothing animates")?;
    let now = settle(&scene, now)?;
    same(&expected, &scene.frame()?, "settled")?;

    let mut server = scene.server()?;
    // The frame at rest, and whatever the client's own commits asked for, is drawn now.
    let _ = server.state_mut().take_light_redraw();
    let _ = server.state_mut().take_surface_dirty();
    for i in 1..20 {
        server
            .state_mut()
            .set_motion_clock(Some(now + i * Duration::from_millis(16)));
        server.pump_once()?;
        let state = server.state_mut();
        check(!state.take_light_redraw(), "a frame after settling")?;
        check(!state.take_surface_dirty(), "a repaint after settling")?;
    }
    drop(server);
    Ok(())
}

#[test]
fn every_tick_of_an_animation_asks_for_a_frame_including_the_last() -> TestResult {
    let (mut scene, start) = animated("motion-frames")?;
    let (left, right) = scene.two_tiled_plain()?;
    let start = settle(&scene, start)?;
    scene.close(&right)?;
    scene.answer(&left, GREEN)?;
    let mut server = scene.server()?;
    for ms in [16, 80, 159, 160] {
        let _ = server.state_mut().take_light_redraw();
        server
            .state_mut()
            .set_motion_clock(Some(start + Duration::from_millis(ms)));
        server.pump_once()?;
        check(
            server.state_mut().take_light_redraw(),
            format!("no frame at {ms} ms"),
        )?;
    }
    check(!server.state().motion_active(), "still running at its end")?;
    drop(server);
    Ok(())
}

#[test]
fn an_opening_window_fades_in_from_nothing() -> TestResult {
    let (mut scene, start) = animated("motion-open")?;
    let only = scene.open("only")?;
    scene.answer(&only, RED)?;
    let start = settle(&scene, start)?;
    scene.close(&only)?;
    let start = settle(&scene, start)?;
    let again = scene.open("again")?;
    scene.answer(&again, BLUE)?;
    let rect = scene.geometry("again")?;
    let fb = scene.frame()?;
    check(
        bare_pixels(&fb, rect)? == rect.width * rect.height,
        "visible at the very start",
    )?;
    set_time(&scene, start + LENGTH / 4)?;
    let fb = scene.frame()?;
    let centre = middle(rect);
    check(
        bare_pixels(&fb, centre)? < centre.width * centre.height,
        "not fading in",
    )?;
    let (blue_missing, _) = wrong_pixels(&fb, centre, BLUE)?;
    check(blue_missing > 0, "opaque after a quarter of the time")?;
    let _ = settle(&scene, start)?;
    let (wrong, at) = wrong_pixels(&scene.frame()?, centre, BLUE)?;
    check(wrong == 0, format!("settled: {wrong} wrong pixels, {at:?}"))
}

fn view_tag(scene: &mut Scene, tag: u8) -> TestResult {
    let done = scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(tag))?;
    check(done.is_some(), "the tag chord did nothing")?;
    scene.roundtrip()
}

#[test]
fn a_tag_switch_crossfades_and_returns_without_waiting() -> TestResult {
    let (mut scene, start) = animated("motion-tags")?;
    let _windows = scene.two_tiled_plain()?;
    let start = settle(&scene, start)?;
    let before = scene.frame()?;
    view_tag(&mut scene, 2)?;
    same_middle(&scene, &before, "first frame of the switch")?;
    set_time(&scene, start + LENGTH / 2)?;
    let (gone, _) = wrong_pixels(&scene.frame()?, middle(scene.geometry("left")?), RED)?;
    check(gone > 0, "the old tag does not fade")?;
    let now = settle(&scene, start)?;
    expect_absent(&scene.frame()?, RED, "tag 2 is empty")?;

    // Back: both windows are already drawn at their size, so nothing is waited for.
    view_tag(&mut scene, 1)?;
    check(!scene.pending()?, "waiting for windows that are ready")?;
    let _ = settle(&scene, now)?;
    same(&before, &scene.frame()?, "back on tag 1")
}

/// The windows' middles look as in `before` (borders lose their focus colour at once).
fn same_middle(scene: &Scene, before: &Framebuffer, what: &str) -> TestResult {
    let now = scene.frame()?;
    for (app, argb) in [("left", RED), ("right", BLUE)] {
        let rect = middle(scene.geometry(app)?);
        let (was, _) = wrong_pixels(before, rect, argb)?;
        let (is, at) = wrong_pixels(&now, rect, argb)?;
        check(
            was == 0 && is == 0,
            format!("{what}: {app} {was} {is} {at:?}"),
        )?;
    }
    Ok(())
}

#[test]
fn input_goes_to_final_positions_while_windows_move() -> TestResult {
    let (mut scene, start) = animated("motion-input")?;
    let (left, right) = scene.two_tiled_plain()?;
    let _ = settle(&scene, start)?;
    let right_old = scene.geometry("right")?;
    scene.close(&right)?;
    scene.answer(&left, GREEN)?;
    // On screen the closed window is still there; the click belongs to its neighbour.
    let (x, y) = (right_old.x + 200, right_old.y + 200);
    let mut server = scene.server()?;
    check(server.state().motion_active(), "nothing moves")?;
    server.handle_pointer_absolute(f64::from(x), f64::from(y))?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
    let wm = server.wm_state();
    drop(server);
    let left_id = wm.windows.iter().find(|w| w.app_id == "left").map(|w| w.id);
    check(
        left_id.is_some() && wm.focused_window_id == left_id,
        "the click did not reach the window",
    )
}

#[test]
fn a_closed_floating_window_fades_above_the_tiles() -> TestResult {
    let (mut scene, start) = animated("motion-float")?;
    let tiled = scene.open("tiled")?;
    scene.answer(&tiled, RED)?;
    let note = scene.open("trellis-note")?;
    scene.answer(&note, BLUE)?;
    let start = settle(&scene, start)?;
    let rect = middle(scene.geometry("trellis-note")?);
    scene.close(&note)?;
    check(!scene.pending()?, "a floating window started a transaction")?;
    let (wrong, at) = wrong_pixels(&scene.frame()?, rect, BLUE)?;
    check(wrong == 0, format!("first frame: {wrong} wrong, {at:?}"))?;
    let _ = settle(&scene, start)?;
    let (wrong, at) = wrong_pixels(&scene.frame()?, rect, RED)?;
    check(wrong == 0, format!("settled: {wrong} wrong, {at:?}"))
}

#[test]
fn the_lock_drops_running_animations_at_once() -> TestResult {
    let (mut scene, start) = animated("motion-lock")?;
    let _ = close_right(&mut scene, start)?;
    check(active(&scene)?, "nothing animates before the lock")?;
    let qh = scene.queue.handle();
    let lock = scene
        .client
        .lock_manager
        .clone()
        .ok_or("no ext_session_lock_manager_v1")?
        .lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "lock not confirmed")?;
    check(!active(&scene)?, "an animation outlived the lock")?;
    let full = Rect {
        x: 0,
        y: 0,
        width: OUT_W,
        height: OUT_H,
    };
    check(
        bare_pixels(&scene.frame()?, full)? == OUT_W * OUT_H,
        "something is drawn although the lock client has no surface",
    )?;
    lock.unlock_and_destroy();
    scene.roundtrip()?;
    check(!active(&scene)?, "animates after unlocking")?;
    expect_absent(&scene.frame()?, BLUE, "the closed window came back")
}

#[test]
fn blackout_and_output_changes_drop_running_animations() -> TestResult {
    let (mut scene, start) = animated("motion-blackout")?;
    let _ = close_right(&mut scene, start)?;
    check(active(&scene)?, "nothing animates before blackout")?;
    let _ = scene
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    scene.roundtrip()?;
    check(!active(&scene)?, "an animation outlived the blackout start")?;
    expect_absent(&scene.frame()?, BLUE, "blackout: the closed window")?;

    let (mut scene, start) = animated("motion-resize")?;
    let _ = close_right(&mut scene, start)?;
    check(active(&scene)?, "nothing animates before the resize")?;
    let mut server = scene.server()?;
    server.state_mut().resize_output(800, 600);
    check(!server.state().motion_active(), "animates across outputs")?;
    drop(server);
    Ok(())
}

/// A window that covers the whole output is only its own pixels: nothing cut, nothing added.
#[test]
fn a_window_covering_the_output_is_plain() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.bar.enabled = false;
    config.tiling.inner_gap_px = 0;
    config.tiling.outer_gap_px = 0;
    let mut scene = Scene::start("motion-plain", config)?;
    let only = scene.open("only")?;
    scene.answer(&only, RED)?;
    let rect = scene.geometry("only")?;
    check(
        (rect.width, rect.height) == (OUT_W, OUT_H),
        format!("must cover the output: {rect:?}"),
    )?;
    let (wrong, at) = wrong_pixels(&scene.frame()?, rect, RED)?;
    check(
        wrong == 0,
        format!("{wrong} pixels are not the window's, {at:?}"),
    )
}
