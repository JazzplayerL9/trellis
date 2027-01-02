//! Touchpad gestures, end to end: three fingers change the workspace, a pinch is the program's.

mod scene_support;

use scene_support::{GREEN, Scene, TestResult, check};
use trellis_comp::touch_gesture::{TouchGesture, What};
use trellis_proto::TrellisConfig;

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
