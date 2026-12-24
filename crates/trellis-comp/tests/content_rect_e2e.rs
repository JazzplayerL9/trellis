//! The client gets the window without its border: sizes, pixels and pointer coordinates.
//!
//! The windows here have an outermost ring of pixels in a colour of their own. If any part of
//! a client is under the border (as the first column of a terminal once was), or if there is
//! room left between the two, that ring is not where these checks look for it.

mod scene_support;

use std::time::Instant;

use scene_support::{
    BLUE, BORDER, OUT_H, OUT_W, RED, SENTINEL, Scene, TestResult, Window, YELLOW, argb_to_rgba,
    check, wrong_pixels,
};
use smithay::backend::input::ButtonState;
use trellis_comp::headless_render::Framebuffer;
use trellis_proto::{Rect, TrellisConfig};

const LEFT_BUTTON: u32 = 0x110;

fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// Answers the newest configure with a red buffer whose outermost pixels are yellow.
fn answer_ringed(scene: &mut Scene, win: &Window) -> TestResult {
    let (serial, w, h) = scene.latest_configure(win)?;
    win.xdg.ack_configure(serial);
    scene.draw_with(win, (w, h), |x, y| {
        if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
            YELLOW
        } else {
            RED
        }
    })
}

/// The buffer from [`answer_ringed`] fills exactly `content`, and nothing of it is outside.
fn expect_ringed(fb: &Framebuffer, content: Rect, when: &str) -> TestResult {
    let inside = trellis_comp::look::shape::shrink(content, 1);
    let (wrong, at) = wrong_pixels(fb, inside, RED)?;
    check(wrong == 0, format!("{when}: inside {content:?}: {at:?}"))?;
    let all = Rect {
        x: 0,
        y: 0,
        width: OUT_W,
        height: OUT_H,
    };
    let yellow = |rect: Rect| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(rect.width * rect.height - wrong_pixels(fb, rect, YELLOW)?.0)
    };
    let ring = content.width * 2 + content.height * 2 - 4;
    check(
        yellow(content)? == ring && yellow(all)? == ring,
        format!("{when}: {} of {ring} ring pixels", yellow(content)?),
    )
}

/// The content of a window whose frame is `rect`.
fn without_border(rect: Rect, border: u32) -> Rect {
    trellis_comp::look::shape::shrink(rect, border)
}

#[test]
fn nothing_of_a_client_is_under_its_border() -> TestResult {
    let mut scene = Scene::start("content-tiled", still())?;
    let left = scene.open("left")?;
    answer_ringed(&mut scene, &left)?;
    let frame = scene.geometry("left")?;
    let content = without_border(frame, BORDER);
    let (_, w, h) = scene.latest_configure(&left)?;
    check(
        (w, h)
            == (
                i32::try_from(content.width)?,
                i32::try_from(content.height)?,
            ),
        format!("configured to {w}x{h} in {frame:?}"),
    )?;
    expect_ringed(&scene.frame()?, content, "alone")?;

    // The same for a tile that shrinks: it waits for, and gets, the content's size.
    let right = scene.open("right")?;
    scene.answer(&right, BLUE)?;
    check(scene.pending()?, "the left window has not answered yet")?;
    expect_ringed(&scene.frame()?, content, "saved frame")?;
    answer_ringed(&mut scene, &left)?;
    check(!scene.pending()?, "the answer must commit")?;
    let content = without_border(scene.geometry("left")?, BORDER);
    expect_ringed(&scene.frame()?, content, "beside another")?;

    // Its last frame stays where it was while the neighbour redraws.
    scene.close(&left)?;
    check(scene.pending()?, "closing must wait for the neighbour")?;
    expect_ringed(&scene.frame()?, content, "closed")
}

#[test]
fn a_new_border_width_resizes_clients() -> TestResult {
    let mut scene = Scene::start("content-width", still())?;
    let only = scene.open("only")?;
    for border in [0, 7] {
        let mut config = still();
        config.theme.border_px = border;
        scene.server()?.state_mut().apply_config(config)?;
        scene.roundtrip()?;
        answer_ringed(&mut scene, &only)?;
        let content = without_border(scene.geometry("only")?, u32::from(border));
        expect_ringed(&scene.frame()?, content, &format!("{border} px"))?;
    }
    Ok(())
}

#[test]
fn a_window_covering_the_output_keeps_its_full_size() -> TestResult {
    let mut config = still();
    config.bar.enabled = false;
    config.tiling.inner_gap_px = 0;
    config.tiling.outer_gap_px = 0;
    let mut scene = Scene::start("content-full", config)?;
    let only = scene.open("only")?;
    answer_ringed(&mut scene, &only)?;
    let full = Rect {
        x: 0,
        y: 0,
        width: OUT_W,
        height: OUT_H,
    };
    expect_ringed(&scene.frame()?, full, "covering")
}

#[test]
fn pointer_coordinates_start_at_the_content_and_the_border_still_focuses() -> TestResult {
    let mut config = still();
    config.input.focus_follows_mouse = false;
    let mut scene = Scene::start("content-pointer", config)?;
    let (left, right) = scene.two_tiled()?;
    let frame = scene.geometry("left")?;
    let content = without_border(frame, BORDER);
    let (x, y) = (f64::from(content.x), f64::from(content.y));

    scene.server()?.handle_pointer_absolute(x, y)?;
    scene.roundtrip()?;
    let first = scene.client.pointer_at.clone();
    check(
        first == Some((left.surface.clone(), 0.0, 0.0)),
        format!("the content's first pixel is {first:?}"),
    )?;

    // One pixel further out is the border: no client is told, but a click focuses the window.
    let focused = |scene: &Scene| -> Result<Option<String>, Box<dyn std::error::Error>> {
        let wm = scene.server()?.wm_state();
        let id = wm.focused_window_id;
        Ok(wm
            .windows
            .into_iter()
            .find(|w| Some(w.id) == id)
            .map(|w| w.app_id))
    };
    check(
        focused(&scene)?.as_deref() == Some("right"),
        "the newest window has the focus",
    )?;
    {
        let mut server = scene.server()?;
        server.handle_pointer_absolute(x - 1.0, y + 50.0)?;
        server.handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
        server.handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
    }
    scene.roundtrip()?;
    check(
        scene.client.pointer_at.is_none(),
        "a client has the pointer while it is on the border",
    )?;
    check(
        focused(&scene)?.as_deref() == Some("left"),
        "a click on the border must focus the window",
    )?;
    drop(right);
    Ok(())
}

/// A window drawn larger or smaller than it is has its content stretched to the border, not
/// a stretched gap between the two.
#[test]
fn content_reaches_the_border_during_an_animation() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.corner_radius_px = 0;
    config.theme.border_px = 6;
    let mut scene = Scene::start("content-motion", config)?;
    let start = Instant::now();
    scene.server()?.state_mut().set_motion_clock(Some(start));
    let left = scene.open("left")?;
    scene.answer(&left, RED)?;
    let tick = |scene: &Scene, ms: u64| -> TestResult {
        let mut server = scene.server()?;
        let at = start + std::time::Duration::from_millis(ms);
        server.state_mut().set_motion_clock(Some(at));
        server.pump_once()?;
        drop(server);
        Ok(())
    };
    for ms in [200, 400, 600] {
        tick(&scene, ms)?;
    }
    let wide = scene.geometry("left")?;
    let right = scene.open("right")?;
    scene.answer(&right, BLUE)?;
    scene.answer(&left, RED)?;
    check(
        scene.server()?.state().motion_active(),
        "the left window must be shrinking",
    )?;
    let fb = scene.frame()?;
    let y = u32::try_from(wide.y)? + wide.height / 2;
    let x = u32::try_from(wide.x)?;
    let red = argb_to_rgba(RED);
    let row: Vec<_> = (x..x + 40).map(|x| fb.get_pixel(x, y)).collect();
    check(
        row.iter().skip(6).all(|p| *p == Some(red)) && !row.contains(&Some(SENTINEL)),
        format!("from the window's edge: {row:?}"),
    )
}
