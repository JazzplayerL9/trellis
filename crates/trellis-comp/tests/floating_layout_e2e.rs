//! The floating layout and windows that float by a key, end to end: real clients against the
//! headless compositor.
//!
//! What must hold:
//! - in the floating layout every window can be moved and resized, by the user and by its own
//!   title bar, and is told that it is not a tile;
//! - a click raises a window, pointing at it does not, and a dialog stays above its window;
//! - changing the layout during a drag ends the drag, and nothing of it is left over;
//! - places survive the tiled layout and a reload;
//! - `Super+Shift+Space` floats one window and puts it back.

mod scene_support;

use scene_support::{BLUE, GREEN, RED, Scene, TestResult, Window, check, expect_fill};
use smithay::backend::input::ButtonState;
use trellis_comp::reload::{ReloadCheckpoint, SavedGuiApp};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{LayoutId, Rect, TrellisConfig};
use wayland_protocols::xdg::shell::client::xdg_toplevel::State;

const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const SUPER_KEY: u32 = 125;

fn start(name: &str) -> Result<Scene, Box<dyn std::error::Error>> {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config.rules.clear();
    Scene::start(name, config)
}

fn chord(scene: &mut Scene, mods: KeyModifiers, key: KeySymbol) -> TestResult {
    let _ = scene.server()?.simulate_key(mods, key)?;
    scene.roundtrip()
}

fn layout(scene: &mut Scene, key: char) -> TestResult {
    chord(scene, KeyModifiers::SUPER, KeySymbol::Letter(key))
}

fn point(scene: &mut Scene, (x, y): (i32, i32)) -> TestResult {
    scene
        .server()?
        .handle_pointer_absolute(f64::from(x), f64::from(y))?;
    scene.roundtrip()
}

fn button(scene: &mut Scene, code: u32, state: ButtonState) -> TestResult {
    scene.server()?.handle_pointer_button(code, state)?;
    scene.roundtrip()
}

fn super_press(scene: &mut Scene, at: (i32, i32), code: u32) -> TestResult {
    point(scene, at)?;
    scene.server()?.inject_evdev_key(SUPER_KEY, true)?;
    button(scene, code, ButtonState::Pressed)?;
    scene.server()?.inject_evdev_key(SUPER_KEY, false)?;
    scene.roundtrip()
}

fn super_drag(scene: &mut Scene, from: (i32, i32), by: (i32, i32), code: u32) -> TestResult {
    super_press(scene, from, code)?;
    point(scene, (from.0 + by.0, from.1 + by.1))?;
    button(scene, code, ButtonState::Released)
}

fn dragging(scene: &Scene) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(scene.server()?.state().is_dragging())
}

fn is_told(scene: &Scene, win: &Window, state: State) -> bool {
    let states = scene.client.states.get(&win.tag);
    states.is_some_and(|states| states.contains(&u32::from(state)))
}

fn expect_at(scene: &Scene, app_id: &str, want: Rect, when: &str) -> TestResult {
    let got = scene.geometry(app_id)?;
    check(got == want, format!("{when}: {got:?}, not {want:?}"))
}

/// The window of colour `argb` is on top around `at`.
fn expect_top(scene: &Scene, (x, y): (i32, i32), argb: u32, when: &str) -> TestResult {
    let spot = Rect {
        x: x - 5,
        y: y - 5,
        width: 10,
        height: 10,
    };
    expect_fill(&scene.frame()?, spot, argb, when)
}

const fn moved(rect: Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    }
}

/// Two windows in the floating layout, `left` (red) moved over `right` (blue).
struct Overlap {
    scene: Scene,
    left: Window,
    right: Window,
    left_at: Rect,
    right_at: Rect,
    /// A point in both.
    both: (i32, i32),
}

fn overlap(name: &str) -> Result<Overlap, Box<dyn std::error::Error>> {
    let mut scene = start(name)?;
    let (left, right) = scene.two_tiled()?;
    let (tile, right_at) = (scene.geometry("left")?, scene.geometry("right")?);
    layout(&mut scene, 'f')?;
    expect_at(&scene, "left", tile, "entering the layout")?;
    expect_at(&scene, "right", right_at, "entering the layout")?;
    super_drag(&mut scene, (tile.x + 50, tile.y + 60), (300, 70), LEFT)?;
    let left_at = moved(tile, 300, 70);
    expect_at(&scene, "left", left_at, "moved")?;
    Ok(Overlap {
        scene,
        left,
        right,
        left_at,
        right_at,
        both: (right_at.x + 60, right_at.y + 200),
    })
}

#[test]
fn windows_in_the_floating_layout_move_resize_and_rise() -> TestResult {
    let mut o = overlap("float-layout")?;
    for win in [&o.left, &o.right] {
        check(
            !is_told(&o.scene, win, State::TiledLeft),
            "told it is tiled",
        )?;
    }
    expect_top(&o.scene, o.both, RED, "the moved one")?;

    // Pointing gives the focus, not the place on top.
    let free = (o.right_at.x + i32::try_from(o.right_at.width)? - 40, 300);
    point(&mut o.scene, free)?;
    expect_top(&o.scene, o.both, RED, "only pointed at")?;
    button(&mut o.scene, LEFT, ButtonState::Pressed)?;
    button(&mut o.scene, LEFT, ButtonState::Released)?;
    expect_top(&o.scene, o.both, BLUE, "clicked")?;
    // Seen and hit are the same window: this moves the blue one.
    super_drag(&mut o.scene, o.both, (0, 40), LEFT)?;
    expect_at(&o.scene, "right", moved(o.right_at, 0, 40), "the upper one")?;
    expect_at(&o.scene, "left", o.left_at, "the lower one")?;

    // The left window's top-left corner is free: resize there.
    let corner = (o.left_at.x + 10, o.left_at.y + 10);
    super_press(&mut o.scene, corner, RIGHT)?;
    check(is_told(&o.scene, &o.left, State::Resizing), "no resizing")?;
    o.scene.answer(&o.left, RED)?;
    point(&mut o.scene, (corner.0 + 30, corner.1 + 20))?;
    o.scene.answer(&o.left, RED)?;
    button(&mut o.scene, RIGHT, ButtonState::Released)?;
    let smaller = Rect {
        x: o.left_at.x + 30,
        y: o.left_at.y + 20,
        width: o.left_at.width - 30,
        height: o.left_at.height - 20,
    };
    expect_at(&o.scene, "left", smaller, "resized")?;
    expect_top(&o.scene, o.both, RED, "resized and so raised")?;

    // The tiled layout, and back.
    layout(&mut o.scene, 't')?;
    check(o.scene.geometry("left")? != smaller, "still floating")?;
    layout(&mut o.scene, 'f')?;
    expect_at(&o.scene, "left", smaller, "back in the layout")
}

#[test]
fn a_title_bar_moves_its_window_in_the_floating_layout() -> TestResult {
    let mut o = overlap("float-client")?;
    let seat = o.scene.client.seat.clone().ok_or("no seat")?;
    let grip = (o.left_at.x + 40, o.left_at.y + 40);
    point(&mut o.scene, grip)?;
    button(&mut o.scene, LEFT, ButtonState::Pressed)?;
    let (serial, ..) = *o.scene.client.buttons.last().ok_or("no press")?;
    o.left.toplevel._move(&seat, serial);
    o.scene.roundtrip()?;
    check(dragging(&o.scene)?, "the request was ignored")?;
    point(&mut o.scene, (grip.0 - 25, grip.1 + 15))?;
    button(&mut o.scene, LEFT, ButtonState::Released)?;
    expect_at(&o.scene, "left", moved(o.left_at, -25, 15), "moved")
}

#[test]
fn changing_the_layout_ends_a_drag() -> TestResult {
    let mut o = overlap("float-change")?;
    layout(&mut o.scene, 't')?;
    let tile = o.scene.geometry("left")?;
    let grip = (tile.x + 40, tile.y + 40);
    for code in [LEFT, RIGHT] {
        layout(&mut o.scene, 'f')?;
        let from = o.scene.geometry("left")?;
        super_press(&mut o.scene, (from.x + 10, from.y + 10), code)?;
        check(dragging(&o.scene)?, "no drag")?;
        layout(&mut o.scene, 't')?;
        check(!dragging(&o.scene)?, "the drag goes on")?;
        check(!is_told(&o.scene, &o.left, State::Resizing), "resizing")?;
        point(&mut o.scene, (from.x + 90, from.y + 90))?;
        button(&mut o.scene, code, ButtonState::Released)?;
        expect_at(&o.scene, "left", tile, "after the drag")?;
        layout(&mut o.scene, 'f')?;
        expect_at(&o.scene, "left", from, "its floating place")?;
        layout(&mut o.scene, 't')?;
    }
    // The other way round: a tile being swapped starts to float.
    super_press(&mut o.scene, grip, LEFT)?;
    check(dragging(&o.scene)?, "no swap")?;
    layout(&mut o.scene, 'f')?;
    check(!dragging(&o.scene)?, "the swap goes on")
}

#[test]
fn a_dialog_stays_above_the_window_it_belongs_to() -> TestResult {
    let mut scene = start("float-dialog")?;
    let main = scene.open("main")?;
    scene.answer(&main, RED)?;
    layout(&mut scene, 'f')?;
    let dialog = scene.open_with("dialog", |top| top.set_parent(Some(&main.toplevel)))?;
    // Asked for its size, as every dialog is.
    let (serial, w, h) = scene.latest_configure(&dialog)?;
    check((w, h) == (0, 0), format!("told {w}x{h}"))?;
    dialog.xdg.ack_configure(serial);
    scene.draw(&dialog, (400, 300), GREEN)?;
    let (below, above) = (scene.geometry("main")?, scene.geometry("dialog")?);
    check(above.width < below.width, "a dialog has its own size")?;
    let middle = (above.x + 100, above.y + 100);
    expect_top(&scene, middle, GREEN, "opened")?;
    point(&mut scene, (below.x + 10, below.y + 10))?;
    button(&mut scene, LEFT, ButtonState::Pressed)?;
    button(&mut scene, LEFT, ButtonState::Released)?;
    expect_top(&scene, middle, GREEN, "its window was clicked")
}

#[test]
fn a_reload_keeps_the_layout_and_the_places() -> TestResult {
    let mut scene = start("float-save")?;
    let win = scene.open("foot")?;
    scene.answer(&win, RED)?;
    layout(&mut scene, 'f')?;
    let tile = scene.geometry("foot")?;
    super_drag(&mut scene, (tile.x + 50, tile.y + 60), (120, 80), LEFT)?;
    let place = moved(tile, 120, 80);
    expect_at(&scene, "foot", place, "moved")?;
    let id = scene.server()?.state().core.focused_window_id();
    let id = id.ok_or("nothing has the focus")?;
    scene.server()?.state_mut().core.set_tile_share(id, 1.5);
    let saved = scene.server()?.build_reload_checkpoint();
    let window = saved.terminals.first().ok_or("nothing was saved")?;
    check(window.place == Some(place), format!("{:?}", window.place))?;
    check(!window.floating, "it does not float by itself")?;

    // The same window as an application that comes back to the new compositor by itself, so
    // that the test starts no terminal.
    let app = SavedGuiApp {
        app_id: "back".to_owned(),
        argv: vec!["true".to_owned()],
        cwd: None,
        slot_index: window.slot_index,
        tag_mask: window.tag_mask,
        floating: window.floating,
        place: window.place,
        fullscreen: window.fullscreen,
        share: window.share,
        tab: window.tab,
        focused: window.focused,
        pid: Some(i32::try_from(std::process::id())?),
    };
    let loaded = ReloadCheckpoint::new(
        saved.selected_tags,
        saved.layout,
        saved.mfact,
        saved.nmaster,
        false,
        false,
        Vec::new(),
        vec![app],
        saved.per_tag_layouts.clone(),
    );
    drop(scene);
    let mut scene = start("float-load")?;
    scene.server()?.apply_reload_checkpoint(&loaded);
    let win = scene.open("back")?;
    scene.answer(&win, BLUE)?;
    check(saved.layout == LayoutId::FLOATING, "the layout")?;
    expect_at(&scene, "back", place, "after the reload")?;
    let id = scene.server()?.state().core.focused_window_id();
    let id = id.ok_or("it came back without the focus")?;
    let share = scene.server()?.state().core.tile_share(id);
    check(
        (share - 1.5).abs() < 0.001,
        format!("its size as a tile: {share}"),
    )?;
    layout(&mut scene, 't')?;
    expect_at(&scene, "back", tile, "tiled")?;
    layout(&mut scene, 'f')?;
    expect_at(&scene, "back", place, "floating again")
}

#[test]
fn a_window_that_covered_the_screen_does_so_after_a_reload() -> TestResult {
    for hidden in [false, true] {
        let mut scene = start("cover-save")?;
        let other = scene.open("other")?;
        scene.answer(&other, RED)?;
        let win = scene.open("cover")?;
        scene.answer(&win, BLUE)?;
        chord(
            &mut scene,
            KeyModifiers::SUPER_SHIFT,
            KeySymbol::Letter('f'),
        )?;
        let covered = scene.geometry("cover")?;
        if hidden {
            chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(2))?;
        }
        let loaded = scene.server()?.build_reload_checkpoint();
        let kept: Vec<_> = loaded.apps.iter().map(|app| app.fullscreen).collect();
        check(kept == [false, true], format!("saved {kept:?}"))?;
        drop(scene);

        let mut scene = start("cover-load")?;
        scene.server()?.apply_reload_checkpoint(&loaded);
        // The one that covers comes first, and the other must not uncover it.
        let win = scene.open("cover")?;
        scene.answer(&win, BLUE)?;
        let other = scene.open("other")?;
        scene.answer(&other, RED)?;
        if hidden {
            chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(1))?;
        }
        expect_at(&scene, "cover", covered, "after the reload")?;
        chord(
            &mut scene,
            KeyModifiers::SUPER_SHIFT,
            KeySymbol::Letter('f'),
        )?;
        check(scene.geometry("cover")? != covered, "it can be left")?;
    }
    Ok(())
}

#[test]
fn a_key_floats_one_window_and_puts_it_back() -> TestResult {
    let mut scene = start("float-key")?;
    let (left, right) = scene.two_tiled()?;
    let (left_at, tile) = (scene.geometry("left")?, scene.geometry("right")?);
    let toggle = |scene: &mut Scene| chord(scene, KeyModifiers::SUPER_SHIFT, KeySymbol::Space);
    toggle(&mut scene)?;
    scene.answer(&right, BLUE)?;
    scene.answer(&left, RED)?;
    let free = scene.geometry("right")?;
    check(free.height < tile.height, "no smaller size")?;
    check(
        !is_told(&scene, &right, State::TiledLeft),
        "told it is tiled",
    )?;
    check(
        is_told(&scene, &left, State::TiledLeft),
        "the other is a tile",
    )?;
    check(
        scene.geometry("left")?.width > left_at.width,
        "a gap is left",
    )?;
    super_drag(&mut scene, (free.x + 50, free.y + 60), (33, -21), LEFT)?;
    let place = moved(free, 33, -21);
    expect_at(&scene, "right", place, "moved")?;
    toggle(&mut scene)?;
    expect_at(&scene, "right", tile, "a tile again")?;
    expect_at(&scene, "left", left_at, "the other one")?;
    toggle(&mut scene)?;
    expect_at(&scene, "right", place, "its last place")
}
