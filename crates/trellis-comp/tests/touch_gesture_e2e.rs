//! Touchpad gestures, end to end: three fingers change the workspace, a pinch is the program's.

mod scene_support;

use scene_support::{GREEN, RED, Scene, TestResult, check, expect_absent, expect_fill, inner};
use trellis_comp::actions::{KeyModifiers, KeySymbol};
use trellis_comp::touch_gesture::{TouchGesture, What};
use trellis_proto::{Rect, TrellisConfig};

fn send(scene: &Scene, all: &[What]) -> TestResult {
    for (time, what) in (1_000..).step_by(10).zip(all) {
        let what = *what;
        scene
            .server()?
            .handle_touch_gesture(TouchGesture { time, what })?;
    }
    Ok(())
}

fn swipe(scene: &mut Scene, fingers: u32, x: f64, cancelled: bool) -> TestResult {
    let (begin, step, end) = (
        What::SwipeBegin(fingers),
        What::SwipeUpdate(x, 1.0),
        What::SwipeEnd(cancelled),
    );
    send(scene, &[begin, step, step, step, step, end])?;
    scene.roundtrip()
}

fn shown(scene: &Scene) -> Result<u16, Box<dyn std::error::Error>> {
    Ok(scene.server()?.state().core.primary_output_view().0)
}

#[test]
fn three_fingers_go_to_the_next_workspace_and_back() -> TestResult {
    let mut scene = Scene::start("swipe", TrellisConfig::default())?;
    for (fingers, x, cancelled, want) in [
        (3, -40.0, false, 0b10),
        (3, -40.0, false, 0b100),
        (4, -40.0, false, 0b100),
        (3, -40.0, true, 0b100),
        (3, 40.0, false, 0b10),
        (3, 40.0, false, 0b1),
        (3, 40.0, false, 0b1),
    ] {
        swipe(&mut scene, fingers, x, cancelled)?;
        let now = shown(&scene)?;
        check(
            now == want,
            format!("{fingers} fingers, {x}: {now:b}, not {want:b}"),
        )?;
    }
    let mut config = TrellisConfig::default();
    config.input.three_finger_tag_swipe = false;
    scene.server()?.state_mut().apply_config(config)?;
    swipe(&mut scene, 3, -40.0, false)?;
    check(shown(&scene)? == 1, "switched off, and it changed")
}

#[test]
fn the_next_workspace_comes_along_with_the_fingers() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.animation_ms = 100;
    let mut scene = Scene::start("swipe-picture", config)?;
    let t0 = std::time::Instant::now();
    let at = |scene: &Scene, ms: u64| -> TestResult {
        let now = t0 + std::time::Duration::from_millis(ms);
        scene.server()?.state_mut().set_motion_clock(Some(now));
        Ok(())
    };
    at(&scene, 0)?;
    let go = |scene: &mut Scene, tag| -> TestResult {
        scene
            .server()?
            .simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(tag))?;
        scene.roundtrip()
    };
    let left = scene.open("left")?;
    scene.answer(&left, RED)?;
    go(&mut scene, 2)?;
    let right = scene.open("right")?;
    scene.answer(&right, GREEN)?;
    go(&mut scene, 1)?;
    at(&scene, 1_000)?;
    scene.roundtrip()?;
    let place = scene.geometry("left")?;
    let whole = scene.frame()?;
    let moved = |rect: Rect, by: i32| Rect {
        x: rect.x + by,
        width: rect.width / 4,
        ..rect
    };
    let wide = i32::try_from(whole.width())?;
    expect_absent(&whole, GREEN, "at rest")?;

    // 216 pixels: 16 to settle, and half a workspace.
    send(
        &scene,
        &[What::SwipeBegin(3), What::SwipeUpdate(-216.0, 0.0)],
    )?;
    scene.roundtrip()?;
    let half = scene.frame()?;
    let in_middle = Rect {
        x: wide / 2 + 40,
        ..moved(inner(place)?, 0)
    };
    expect_fill(&half, in_middle, GREEN, "the next one is half in")?;
    let still = Rect { x: 40, ..in_middle };
    expect_fill(&half, still, RED, "this one is half out")?;
    check(shown(&scene)? == 1, "it changed before the fingers lifted")?;

    // Back with them: nothing has happened.
    send(
        &scene,
        &[What::SwipeUpdate(200.0, 0.0), What::SwipeEnd(false)],
    )?;
    at(&scene, 2_000)?;
    scene.roundtrip()?;
    check(shown(&scene)? == 1, "it changed although they went back")?;
    expect_absent(&scene.frame()?, GREEN, "after going back")?;

    // Without the round corners.
    let middle = Rect {
        y: in_middle.y + 20,
        height: in_middle.height - 40,
        ..moved(place, 40)
    };
    swipe(&mut scene, 3, -80.0, false)?;
    at(&scene, 3_000)?;
    scene.roundtrip()?;
    check(shown(&scene)? == 0b10, "it did not change")?;
    expect_fill(&scene.frame()?, middle, GREEN, "the next one")?;
    expect_absent(&scene.frame()?, RED, "after the change")
}

#[test]
fn a_pinch_reaches_the_program_under_the_pointer() -> TestResult {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    let mut scene = Scene::start("pinch", config)?;
    let window = scene.open("page")?;
    scene.answer(&window, GREEN)?;
    let on = scene.geometry("page")?;
    let (x, y) = (f64::from(on.x) + 50.0, f64::from(on.y) + 50.0);
    scene.server()?.handle_pointer_absolute(x, y)?;
    scene.roundtrip()?;
    let qh = scene.queue.handle();
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    let gestures = scene.client.gestures.as_ref().ok_or("no gestures")?;
    let _pinch = gestures.get_pinch_gesture(&pointer, &qh, ());
    scene.roundtrip()?;
    let update = What::PinchUpdate {
        delta: (0.0, 0.0),
        scale: 1.5,
        rotation: 0.0,
    };
    send(
        &scene,
        &[What::PinchBegin(2), update, What::PinchEnd(false)],
    )?;
    scene.roundtrip()?;
    let heard = scene.client.pinches.join(", ");
    check(heard == "begin 2, scale 1.5, end 0", heard)
}
