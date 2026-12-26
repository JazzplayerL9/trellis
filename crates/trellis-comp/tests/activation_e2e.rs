//! Windows that ask for the focus, and pointer shapes that clients name.
//!
//! What must hold: a window gets the focus only for a press of the user just before, made in
//! the program that passes the request on; otherwise it is marked as urgent and nothing else
//! changes.

mod scene_support;

use scene_support::{BLUE, GREEN, Scene, TestResult, Window, check, connect};
use smithay::backend::input::ButtonState;
use trellis_comp::cursor::CursorShape;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::TrellisConfig;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

const LEFT: u32 = 0x110;
const KEY_A: u32 = 30;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Two windows: "browser", and "terminal" which has the focus and the pointer.
fn two(name: &str) -> Res<(Scene, Window, Window)> {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    let mut scene = Scene::start(name, config)?;
    let browser = scene.open("browser")?;
    scene.answer(&browser, BLUE)?;
    let terminal = scene.open("terminal")?;
    scene.answer(&terminal, GREEN)?;
    scene.answer(&browser, BLUE)?;
    let rect = scene.geometry("terminal")?;
    let (x, y) = (f64::from(rect.x) + 50.0, f64::from(rect.y) + 50.0);
    scene.server()?.handle_pointer_absolute(x, y)?;
    scene.roundtrip()?;
    expect_focus(&scene, "terminal", false, "at first")?;
    Ok((scene, browser, terminal))
}

/// Clicks where the pointer is and returns the serial the client got.
fn click(scene: &mut Scene) -> Res<u32> {
    let mut server = scene.server()?;
    server.handle_pointer_button(LEFT, ButtonState::Pressed)?;
    server.handle_pointer_button(LEFT, ButtonState::Released)?;
    drop(server);
    scene.roundtrip()?;
    let press = scene.client.buttons.iter().rfind(|(_, _, down)| *down);
    Ok(press.ok_or("the click did not arrive")?.0)
}

/// A token of the scene's client, for the press `serial`.
fn token(scene: &mut Scene, serial: Option<u32>) -> Res<String> {
    let qh = scene.queue.handle();
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    let manager = scene.client.activation.as_ref().ok_or("no activation")?;
    let token = manager.get_activation_token(&qh, ());
    if let Some(serial) = serial {
        token.set_serial(serial, &seat);
    }
    token.commit();
    scene.roundtrip()?;
    token.destroy();
    Ok(scene.client.tokens.pop().ok_or("no token")?)
}

fn activate(scene: &mut Scene, window: &Window, token: String) -> TestResult {
    let manager = scene.client.activation.as_ref().ok_or("no activation")?;
    manager.activate(token, &window.surface);
    scene.roundtrip()
}

/// `app_id` has the focus, and whether "browser" is urgent.
fn expect_focus(scene: &Scene, app_id: &str, urgent: bool, when: &str) -> TestResult {
    let wm = scene.server()?.wm_state();
    let focused = wm
        .windows
        .iter()
        .find(|w| Some(w.id) == wm.focused_window_id)
        .map(|w| w.app_id.as_str());
    check(
        focused == Some(app_id),
        format!("{when}: {focused:?} has the focus"),
    )?;
    let marked = wm.windows.iter().any(|w| w.app_id == "browser" && w.urgent);
    check(marked == urgent, format!("{when}: urgent is {marked}"))
}

#[test]
fn a_click_just_before_brings_the_other_window_to_the_front() -> TestResult {
    let (mut scene, browser, terminal) = two("act-click")?;
    let serial = click(&mut scene)?;
    let link = token(&mut scene, Some(serial))?;
    activate(&mut scene, &browser, link.clone())?;
    expect_focus(&scene, "browser", false, "after the click")?;
    // Once is enough: back in the terminal, the same token does nothing.
    click(&mut scene)?;
    expect_focus(&scene, "terminal", false, "clicked")?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "terminal", false, "used twice")?;

    // From another tag too.
    {
        let mut server = scene.server()?;
        server.simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
        server.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Digit(3))?;
    }
    scene.roundtrip()?;
    scene.answer(&terminal, GREEN)?;
    expect_focus(&scene, "terminal", false, "the browser is on tag 3")?;
    let serial = click(&mut scene)?;
    let link = token(&mut scene, Some(serial))?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "browser", false, "on another tag")
}

#[test]
fn without_a_fresh_press_a_window_is_only_marked() -> TestResult {
    let (mut scene, browser, _terminal) = two("act-urgent")?;
    let none = token(&mut scene, None)?;
    activate(&mut scene, &browser, none)?;
    expect_focus(&scene, "terminal", true, "no serial")?;
    let tag = scene
        .server()?
        .wm_state()
        .outputs
        .first()
        .map(|o| o.urgent_tags);
    check(tag == Some(1), format!("urgent tags: {tag:?}"))?;
    let unmark = |scene: &mut Scene| -> TestResult {
        // Not in the loop's head: the server would stay locked.
        let windows = scene.server()?.wm_state().windows;
        for window in windows {
            let mut server = scene.server()?;
            server.state_mut().core.set_urgent(window.id, false);
        }
        Ok(())
    };

    // A serial from before the last press.
    unmark(&mut scene)?;
    let old = click(&mut scene)?;
    click(&mut scene)?;
    let link = token(&mut scene, Some(old))?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "terminal", true, "an old serial")?;

    // The user typed on.
    unmark(&mut scene)?;
    let serial = click(&mut scene)?;
    let link = token(&mut scene, Some(serial))?;
    scene.server()?.inject_evdev_key(KEY_A, true)?;
    scene.server()?.inject_evdev_key(KEY_A, false)?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "terminal", true, "typed on")?;

    // The user used a shortcut, which no client hears of.
    unmark(&mut scene)?;
    let serial = click(&mut scene)?;
    let link = token(&mut scene, Some(serial))?;
    scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('t'))?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "terminal", true, "used a shortcut")?;

    // The same, but the program asks for its token only afterwards.
    unmark(&mut scene)?;
    let serial = click(&mut scene)?;
    scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('t'))?;
    let link = token(&mut scene, Some(serial))?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "terminal", true, "a token after a shortcut")
}

#[test]
fn a_program_cannot_use_a_press_that_another_one_got() -> TestResult {
    let (mut scene, browser, _terminal) = two("act-other")?;
    let serial = click(&mut scene)?;
    let (mut conn, mut queue, mut client) = connect(&scene.socket)?;
    let mut swap = |scene: &mut Scene| {
        std::mem::swap(&mut scene.conn, &mut conn);
        std::mem::swap(&mut scene.queue, &mut queue);
        std::mem::swap(&mut scene.client, &mut client);
    };
    swap(&mut scene);
    let stolen = token(&mut scene, Some(serial))?;
    swap(&mut scene);
    activate(&mut scene, &browser, stolen)?;
    expect_focus(&scene, "terminal", true, "another program's click")
}

#[test]
fn a_window_that_opened_meanwhile_keeps_the_focus() -> TestResult {
    let (mut scene, browser, terminal) = two("act-new")?;
    let serial = click(&mut scene)?;
    let link = token(&mut scene, Some(serial))?;
    let new = scene.open("new")?;
    scene.answer(&new, GREEN)?;
    scene.answer(&terminal, GREEN)?;
    activate(&mut scene, &browser, link)?;
    expect_focus(&scene, "new", true, "a new window")
}

#[test]
fn a_locked_session_stays_as_it_is() -> TestResult {
    let (mut scene, browser, _terminal) = two("act-lock")?;
    let serial = click(&mut scene)?;
    let before = token(&mut scene, Some(serial))?;
    let qh = scene.queue.handle();
    let manager = scene.client.lock_manager.clone().ok_or("no lock")?;
    let lock = manager.lock(&qh, ());
    scene.roundtrip()?;
    activate(&mut scene, &browser, before)?;
    let during = token(&mut scene, Some(serial))?;
    lock.unlock_and_destroy();
    scene.roundtrip()?;
    expect_focus(&scene, "terminal", true, "asked while locked")?;
    activate(&mut scene, &browser, during)?;
    expect_focus(&scene, "terminal", true, "made while locked")
}

#[test]
fn the_pointer_takes_the_shape_the_client_names() -> TestResult {
    let (mut scene, _browser, _terminal) = two("shape")?;
    let qh = scene.queue.handle();
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    let manager = scene.client.cursor_shapes.clone().ok_or("no shapes")?;
    let device = manager.get_pointer(&pointer, &qh, ());
    let shape = |scene: &Scene| -> Res<CursorShape> { Ok(scene.server()?.state().cursor_shape()) };
    for (named, want) in [
        (Shape::Text, CursorShape::Text),
        (Shape::Pointer, CursorShape::Hand),
        (Shape::Crosshair, CursorShape::Crosshair),
        (Shape::NotAllowed, CursorShape::NotAllowed),
        (Shape::Wait, CursorShape::Wait),
        (Shape::Grabbing, CursorShape::Move),
        (Shape::ColResize, CursorShape::ResizeEw),
        (Shape::SResize, CursorShape::ResizeNs),
        (Shape::SeResize, CursorShape::ResizeNwse),
        (Shape::NeswResize, CursorShape::ResizeNesw),
        (Shape::ZoomIn, CursorShape::Arrow),
        (Shape::Text, CursorShape::Text),
    ] {
        device.set_shape(scene.client.entered.ok_or("no enter")?, named);
        scene.roundtrip()?;
        check(
            shape(&scene)? == want,
            format!("{named:?}: {:?}", shape(&scene)?),
        )?;
    }
    // On the bar the desktop decides.
    scene.server()?.handle_pointer_absolute(600.0, 5.0)?;
    scene.roundtrip()?;
    check(
        shape(&scene)? == CursorShape::Arrow,
        "still the client's shape",
    )
}
