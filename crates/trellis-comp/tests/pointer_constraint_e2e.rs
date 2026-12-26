//! Games and 3D programs that hold the pointer, end to end.
//!
//! What must hold:
//! - a locked pointer stays, a confined one stays in its region, and the client still hears
//!   every movement of the mouse;
//! - only the window with both the pointer and the keyboard can hold it;
//! - Super, the session lock, a menu and a change of focus free it at once;
//! - afterwards it is where the client drew its own, and visible.

mod scene_support;

use scene_support::{BLUE, GREEN, Scene, TestResult, Window, check};
use smithay::backend::input::ButtonState;
use trellis_comp::cursor::CursorShape;
use trellis_comp::wayland_headless::PointerMotion;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{Rect, TrellisConfig};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_confined_pointer_v1::ZwpConfinedPointerV1;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_locked_pointer_v1::ZwpLockedPointerV1;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::Lifetime;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::KeyboardInteractivity;

const LEFT: u32 = 0x110;
const SUPER_KEY: u32 = 125;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// One tiled window, drawn, with the pointer at (300, 200) of it.
fn game(name: &str) -> Res<(Scene, Window, Rect)> {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    let mut scene = Scene::start(name, config)?;
    let win = scene.open("game")?;
    scene.answer(&win, GREEN)?;
    let rect = scene_support::inner(scene.geometry("game")?)?;
    point(&mut scene, on(rect, 300.0, 200.0))?;
    Ok((scene, win, rect))
}

fn on(rect: Rect, x: f64, y: f64) -> (f64, f64) {
    (f64::from(rect.x) + x, f64::from(rect.y) + y)
}

fn point(scene: &mut Scene, to: (f64, f64)) -> TestResult {
    scene.server()?.handle_pointer_absolute(to.0, to.1)?;
    scene.roundtrip()
}

fn shove(scene: &mut Scene, x: f64, y: f64) -> TestResult {
    scene.server()?.handle_pointer_motion(&PointerMotion {
        delta: (x, y),
        unaccelerated: (x / 2.0, y / 2.0),
        utime: 5_000_000_123,
    })?;
    scene.roundtrip()
}

fn super_key(scene: &mut Scene, down: bool) -> TestResult {
    scene.server()?.inject_evdev_key(SUPER_KEY, down)?;
    scene.roundtrip()
}

fn click(scene: &mut Scene) -> TestResult {
    let mut server = scene.server()?;
    server.handle_pointer_button(LEFT, ButtonState::Pressed)?;
    server.handle_pointer_button(LEFT, ButtonState::Released)?;
    drop(server);
    scene.roundtrip()
}

fn lock(scene: &mut Scene, win: &Window, lifetime: Lifetime) -> Res<ZwpLockedPointerV1> {
    let qh = scene.queue.handle();
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    let manager = scene.client.constraints.as_ref().ok_or("no constraints")?;
    let lock = manager.lock_pointer(&win.surface, &pointer, None, lifetime, &qh, ());
    scene.roundtrip()?;
    Ok(lock)
}

fn confine(scene: &mut Scene, win: &Window, region: Option<[i32; 4]>) -> Res<ZwpConfinedPointerV1> {
    let qh = scene.queue.handle();
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    let compositor = scene.client.compositor.clone().ok_or("no compositor")?;
    let region = region.map(|[x, y, w, h]| {
        let region = compositor.create_region(&qh, ());
        region.add(x, y, w, h);
        region
    });
    let manager = scene.client.constraints.as_ref().ok_or("no constraints")?;
    let (surface, how) = (&win.surface, Lifetime::Persistent);
    let confined = manager.confine_pointer(surface, &pointer, region.as_ref(), how, &qh, ());
    scene.roundtrip()?;
    Ok(confined)
}

fn hear_motion(scene: &mut Scene) -> TestResult {
    let qh = scene.queue.handle();
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    let manager = scene
        .client
        .relative
        .as_ref()
        .ok_or("no relative pointer")?;
    let _ = manager.get_relative_pointer(&pointer, &qh, ());
    scene.roundtrip()
}

fn expect_at(scene: &Scene, want: (f64, f64), when: &str) -> TestResult {
    let got = scene.server()?.state().pointer_position();
    check(
        (got.0 - want.0).abs() < 1.0 && (got.1 - want.1).abs() < 1.0,
        format!("{when}: the pointer is at {got:?}, not {want:?}"),
    )
}

fn expect_held(scene: &Scene, want: &[&str], when: &str) -> TestResult {
    check(
        scene.client.held == want,
        format!("{when}: {:?}, not {want:?}", scene.client.held),
    )?;
    let last = want.last().is_some_and(|word| !word.starts_with("un"));
    check(
        scene.server()?.state().pointer_is_held() == last,
        format!("{when}: held is not {last}"),
    )
}

#[test]
fn a_locked_pointer_stays_and_the_client_hears_the_mouse() -> TestResult {
    let (mut scene, win, rect) = game("hold-lock")?;
    hear_motion(&mut scene)?;
    // Without a constraint there are both kinds of events.
    shove(&mut scene, 10.0, 6.0)?;
    let heard = ([10.0, 6.0, 5.0, 3.0], 5_000_000_123);
    check(
        scene.client.motions == [heard],
        format!("{:?}", scene.client.motions),
    )?;
    expect_at(&scene, on(rect, 310.0, 206.0), "before")?;
    let seen = scene.client.pointer_at.clone();

    let lock = lock(&mut scene, &win, Lifetime::Persistent)?;
    expect_held(&scene, &["locked"], "locked")?;
    shove(&mut scene, 10.0, 6.0)?;
    check(scene.client.motions.len() == 2, "the movement is missing")?;
    expect_at(&scene, on(rect, 310.0, 206.0), "locked")?;
    check(scene.client.pointer_at == seen, "wl_pointer moved")?;
    // A device that reports positions: the difference counts.
    let from = on(rect, 300.0, 200.0);
    point(&mut scene, (from.0 + 7.0, from.1 - 3.0))?;
    let last = scene.client.motions.last().map(|(way, _)| *way);
    check(last == Some([7.0, -3.0, 7.0, -3.0]), format!("{last:?}"))?;
    expect_at(&scene, on(rect, 310.0, 206.0), "still locked")?;
    lock.destroy();
    scene.roundtrip()?;
    check(!scene.server()?.state().pointer_is_held(), "still held")?;
    shove(&mut scene, 10.0, 6.0)?;
    expect_at(&scene, on(rect, 320.0, 212.0), "afterwards")
}

#[test]
fn the_pointer_comes_back_where_the_client_drew_it() -> TestResult {
    let (mut scene, win, rect) = game("hold-hint")?;
    let held = lock(&mut scene, &win, Lifetime::Persistent)?;
    held.set_cursor_position_hint(40.0, 60.0);
    win.surface.commit();
    scene.roundtrip()?;
    expect_at(&scene, on(rect, 300.0, 200.0), "while locked")?;
    held.destroy();
    scene.roundtrip()?;
    expect_at(&scene, on(rect, 40.0, 60.0), "afterwards")?;
    let at = scene.client.pointer_at.as_ref().map(|(_, x, y)| (*x, *y));
    check(at == Some((40.0, 60.0)), format!("the client has {at:?}"))?;
    // A hint outside the window counts for nothing.
    let held = lock(&mut scene, &win, Lifetime::Persistent)?;
    held.set_cursor_position_hint(-500.0, 60.0);
    win.surface.commit();
    scene.roundtrip()?;
    held.destroy();
    scene.roundtrip()?;
    expect_at(&scene, on(rect, 40.0, 60.0), "after a bad hint")
}

#[test]
fn a_confined_pointer_stays_in_its_region() -> TestResult {
    let (mut scene, win, rect) = game("hold-confine")?;
    let confined = confine(&mut scene, &win, Some([100, 50, 100, 100]))?;
    expect_held(&scene, &[], "outside the region")?;
    shove(&mut scene, -150.0, -100.0)?;
    expect_held(&scene, &["confined"], "inside the region")?;
    shove(&mut scene, 400.0, 20.0)?;
    expect_at(&scene, on(rect, 199.5, 120.0), "at the right")?;
    shove(&mut scene, -400.0, -400.0)?;
    expect_at(&scene, on(rect, 100.5, 50.5), "in the corner")?;
    // A new region counts from the commit on.
    let qh = scene.queue.handle();
    let compositor = scene.client.compositor.clone().ok_or("no compositor")?;
    let wider = compositor.create_region(&qh, ());
    wider.add(100, 50, 300, 100);
    confined.set_region(Some(&wider));
    scene.roundtrip()?;
    shove(&mut scene, 400.0, 0.0)?;
    expect_at(&scene, on(rect, 199.5, 50.5), "before the commit")?;
    win.surface.commit();
    scene.roundtrip()?;
    shove(&mut scene, 400.0, 0.0)?;
    expect_at(&scene, on(rect, 399.5, 50.5), "after the commit")?;
    confined.destroy();
    scene.roundtrip()?;
    // The whole window, border not included, if no region is named.
    let _whole = confine(&mut scene, &win, None)?;
    shove(&mut scene, -5000.0, -5000.0)?;
    expect_at(&scene, on(rect, 0.5, 0.5), "in the corner of the window")
}

#[test]
fn super_frees_the_pointer_until_the_window_is_clicked() -> TestResult {
    let (mut scene, win, rect) = game("hold-super")?;
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    pointer.set_cursor(scene.client.entered.ok_or("no enter")?, None, 0, 0);
    let _lock = lock(&mut scene, &win, Lifetime::Persistent)?;
    let shape = |scene: &Scene| -> Res<CursorShape> { Ok(scene.server()?.state().cursor_shape()) };
    check(shape(&scene)? == CursorShape::Hidden, "the client hides it")?;
    super_key(&mut scene, true)?;
    expect_held(&scene, &["locked", "unlocked"], "Super down")?;
    check(
        shape(&scene)? == CursorShape::Arrow,
        "a free pointer is visible",
    )?;
    super_key(&mut scene, false)?;
    shove(&mut scene, 20.0, 0.0)?;
    expect_at(&scene, on(rect, 320.0, 200.0), "free")?;
    expect_held(&scene, &["locked", "unlocked"], "Super up")?;
    click(&mut scene)?;
    expect_held(&scene, &["locked", "unlocked", "locked"], "clicked")?;
    check(shape(&scene)? == CursorShape::Hidden, "hidden again")
}

#[test]
fn whatever_takes_the_focus_frees_the_pointer() -> TestResult {
    let (mut scene, win, rect) = game("hold-focus")?;
    let held = lock(&mut scene, &win, Lifetime::Persistent)?;
    held.set_cursor_position_hint(40.0, 60.0);
    win.surface.commit();
    scene.roundtrip()?;

    // The session lock.
    let qh = scene.queue.handle();
    let manager = scene.client.lock_manager.clone().ok_or("no lock")?;
    let session = manager.lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "the session is not locked")?;
    expect_held(&scene, &["locked", "unlocked"], "session locked")?;
    expect_at(&scene, on(rect, 300.0, 200.0), "it does not jump")?;
    session.unlock_and_destroy();
    scene.roundtrip()?;
    expect_held(&scene, &["locked", "unlocked", "locked"], "unlocked")?;

    // A menu that takes the keyboard, elsewhere on the screen.
    scene.client.held.clear();
    let compositor = scene.client.compositor.clone().ok_or("no compositor")?;
    let shell = scene.client.layer_shell.clone().ok_or("no layer shell")?;
    let surface = compositor.create_surface(&qh, ());
    let name = "menu".to_owned();
    let menu = shell.get_layer_surface(&surface, None, Layer::Overlay, name, &qh, ());
    menu.set_size(50, 50);
    menu.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    surface.commit();
    scene.roundtrip()?;
    scene.fill(&surface, (50, 50), BLUE)?;
    expect_held(&scene, &["unlocked"], "a menu")?;
    menu.destroy();
    surface.destroy();
    scene.roundtrip()?;
    expect_held(&scene, &["unlocked", "locked"], "the menu is gone")?;

    // Another window, though the pointer is not over it.
    scene.client.held.clear();
    let other = scene.open("other")?;
    scene.answer(&other, BLUE)?;
    scene.answer(&win, GREEN)?;
    check(!scene.pending()?, "still changing the layout")?;
    check(
        !scene.server()?.state().pointer_is_held(),
        "held without the keyboard",
    )?;
    check(
        scene.client.held.last() == Some(&"unlocked"),
        "it was not told",
    )?;
    scene
        .server()?
        .simulate_key(KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    scene.roundtrip()?;
    check(
        scene.client.held.last() == Some(&"locked"),
        "it does not come back",
    )?;
    held.destroy();
    scene.close(&win)?;
    check(
        !scene.server()?.state().pointer_is_held(),
        "held by a closed window",
    )
}

#[test]
fn a_window_holds_nothing_from_a_distance_and_a_oneshot_only_once() -> TestResult {
    let (mut scene, win, rect) = game("hold-once")?;
    // On the bar, not on the window.
    point(&mut scene, (600.0, 5.0))?;
    let _once = lock(&mut scene, &win, Lifetime::Oneshot)?;
    expect_held(&scene, &[], "from a distance")?;
    shove(&mut scene, 5.0, 5.0)?;
    expect_at(&scene, (605.0, 10.0), "free")?;
    point(&mut scene, on(rect, 300.0, 200.0))?;
    expect_held(&scene, &["locked"], "on the window")?;
    super_key(&mut scene, true)?;
    super_key(&mut scene, false)?;
    click(&mut scene)?;
    expect_held(&scene, &["locked", "unlocked"], "once is once")?;
    // Nothing takes the pointer while Super is down.
    scene.client.held.clear();
    super_key(&mut scene, true)?;
    let _again = lock(&mut scene, &win, Lifetime::Persistent)?;
    expect_held(&scene, &[], "Super is down")?;
    super_key(&mut scene, false)?;
    expect_held(&scene, &["locked"], "Super is up")
}

#[test]
fn a_hidden_pointer_is_back_on_the_next_window() -> TestResult {
    let (mut scene, win, _) = game("hold-hidden")?;
    let pointer = scene.client.pointer.clone().ok_or("no pointer")?;
    pointer.set_cursor(scene.client.entered.ok_or("no enter")?, None, 0, 0);
    scene.roundtrip()?;
    let shape = |scene: &Scene| -> Res<CursorShape> { Ok(scene.server()?.state().cursor_shape()) };
    check(shape(&scene)? == CursorShape::Hidden, "not hidden")?;
    // The new window takes half of the screen, the pointer included.
    let other = scene.open("other")?;
    scene.answer(&other, BLUE)?;
    scene.answer(&win, GREEN)?;
    let rect = scene.geometry("other")?;
    point(&mut scene, on(rect, 50.0, 50.0))?;
    check(shape(&scene)? == CursorShape::Arrow, "still hidden")?;
    // Straight from one to the other, with nothing between.
    let game = scene.geometry("game")?;
    point(&mut scene, on(game, 50.0, 50.0))?;
    pointer.set_cursor(scene.client.entered.ok_or("no enter")?, None, 0, 0);
    scene.roundtrip()?;
    check(shape(&scene)? == CursorShape::Hidden, "not hidden again")?;
    point(&mut scene, on(rect, 50.0, 50.0))?;
    check(shape(&scene)? == CursorShape::Arrow, "hidden on the other")
}
