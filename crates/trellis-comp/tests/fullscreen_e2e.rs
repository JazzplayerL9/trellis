//! Fullscreen windows end to end: real clients against the headless compositor.
//!
//! What must hold:
//! - a fullscreen window has every pixel of the output, the bar's place included, and the
//!   pointer there; its client is told the size and the state;
//! - leaving puts it back into its tile or floating rectangle, and its neighbours never notice;
//! - `overlay` surfaces, and `top` ones that take the keyboard, stay above it and usable; the
//!   bar and other `top` ones do not;
//! - nothing covers the screen from the background, and nothing the user focuses stays hidden;
//! - closing, crashing, tags, output changes, the lock and animations leave no trace of it.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{
    BLUE, GREEN, OUT_H, OUT_W, RED, SENTINEL, Scene, TestResult, Window, YELLOW, argb_to_rgba,
    check, connect, expect_absent, expect_fill, wrong_pixels,
};
use smithay::backend::input::ButtonState;
use trellis_comp::headless_render::{Framebuffer, hit_test_bar_tag};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{Rect, TrellisConfig};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::State;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: OUT_W,
    height: OUT_H,
};
const BLACK: u32 = 0xff00_0000;
const WHITE: u32 = 0xffff_ffff;
const LEFT_BUTTON: u32 = 0x110;
/// The size of [`SCREEN`] as a configure has it.
const FULL: (i32, i32) = (1280, 720);

fn still() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config
}

/// Every pixel of `rect` is `argb`.
fn all(fb: &Framebuffer, rect: Rect, argb: u32, when: &str) -> TestResult {
    let (wrong, first) = wrong_pixels(fb, rect, argb)?;
    check(
        wrong == 0,
        format!("{when}: {wrong} pixels of {rect:?} are not {argb:#010x}; first {first:?}"),
    )
}

fn size(scene: &Scene, win: &Window) -> Result<(i32, i32), String> {
    let (_, w, h) = scene.latest_configure(win)?;
    Ok((w, h))
}

fn has(scene: &Scene, win: &Window, state: State) -> bool {
    let states = scene.client.states.get(&win.tag);
    states.is_some_and(|states| states.contains(&u32::from(state)))
}

fn configures(scene: &Scene, win: &Window) -> usize {
    scene.client.configures.get(&win.tag).map_or(0, Vec::len)
}

/// The app id of the window covering the screen in the exported state.
fn cover(scene: &Scene) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let wm = scene.server()?.wm_state();
    let id = wm.fullscreen_window_on("HEADLESS-0");
    let window = wm.windows.into_iter().find(|w| Some(w.id) == id);
    Ok(window.map(|w| w.app_id))
}

fn expect_cover(scene: &Scene, app_id: Option<&str>, when: &str) -> TestResult {
    let got = cover(scene)?;
    check(got.as_deref() == app_id, format!("{when}: {got:?} covers"))
}

/// Asks for fullscreen and draws at the size it is given.
fn go_fullscreen(scene: &mut Scene, win: &Window, argb: u32) -> TestResult {
    win.toplevel.set_fullscreen(None);
    scene.roundtrip()?;
    scene.answer(win, argb)?;
    check(!scene.pending()?, "fullscreen is still pending")?;
    all(&scene.frame()?, SCREEN, argb, "fullscreen")
}

fn key(scene: &mut Scene, mods: KeyModifiers, key: KeySymbol) -> TestResult {
    scene.server()?.simulate_key(mods, key)?;
    scene.roundtrip()
}

fn toggle(scene: &mut Scene) -> TestResult {
    key(scene, KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('f'))
}

fn point(scene: &mut Scene, x: f64, y: f64) -> TestResult {
    scene.server()?.handle_pointer_absolute(x, y)?;
    scene.roundtrip()
}

fn click(scene: &mut Scene, x: f64, y: f64) -> TestResult {
    point(scene, x, y)?;
    let mut server = scene.server()?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Pressed)?;
    server.handle_pointer_button(LEFT_BUTTON, ButtonState::Released)?;
    drop(server);
    scene.roundtrip()
}

/// The pointer is on `surface`, at `(x, y)` of it.
fn expect_pointer(scene: &Scene, surface: &WlSurface, at: (f64, f64), when: &str) -> TestResult {
    let got = scene.client.pointer_at.as_ref();
    check(
        got.is_some_and(|(s, x, y)| {
            s == surface && (x - at.0).abs() < 0.01 && (y - at.1).abs() < 0.01
        }),
        format!("{when}: pointer at {got:?}"),
    )
}

struct Panel {
    surface: WlSurface,
    _layer: ZwlrLayerSurfaceV1,
}

/// A layer surface of `size` in the top-left corner, drawn in `argb`. A bar is as wide as the
/// screen.
fn panel(
    scene: &mut Scene,
    namespace: &str,
    layer: Layer,
    keyboard: KeyboardInteractivity,
    (w, h): (i32, i32),
    argb: u32,
) -> Result<Panel, Box<dyn std::error::Error>> {
    let qh = scene.queue.handle();
    let compositor = scene.client.compositor.clone().ok_or("no wl_compositor")?;
    let shell = scene.client.layer_shell.clone().ok_or("no layer shell")?;
    let surface = compositor.create_surface(&qh, ());
    let role = shell.get_layer_surface(&surface, None, layer, namespace.to_owned(), &qh, ());
    let bar = namespace == "trellis-bar";
    role.set_anchor(if bar {
        Anchor::Top | Anchor::Left | Anchor::Right
    } else {
        Anchor::Top | Anchor::Left
    });
    role.set_size(if bar { 0 } else { u32::try_from(w)? }, u32::try_from(h)?);
    role.set_exclusive_zone(if bar { h } else { -1 });
    role.set_keyboard_interactivity(keyboard);
    surface.commit();
    scene.roundtrip()?;
    scene.fill(&surface, (w, h), argb)?;
    Ok(Panel {
        surface,
        _layer: role,
    })
}

/// The Trellis bar in yellow, where the configuration puts it.
fn bar(scene: &mut Scene) -> Result<(Panel, Rect), Box<dyn std::error::Error>> {
    let height = u32::from(TrellisConfig::default().bar.height_px);
    let place = Rect { height, ..SCREEN };
    let shown = panel(
        scene,
        "trellis-bar",
        Layer::Top,
        KeyboardInteractivity::None,
        (FULL.0, i32::try_from(height)?),
        YELLOW,
    )?;
    Ok((shown, place))
}

#[test]
fn a_tiled_window_covers_the_bar_and_goes_back_to_its_tile() -> TestResult {
    let mut scene = Scene::start("fs-tiled", still())?;
    let (_bar, bar_at) = bar(&mut scene)?;
    let (left, right) = scene.two_tiled()?;
    let (slot, slot_size) = (scene.geometry("right")?, size(&scene, &right)?);
    let neighbour = configures(&scene, &left);
    let before = scene.frame()?;
    all(&before, bar_at, YELLOW, "the bar at first")?;

    right.toplevel.set_fullscreen(None);
    scene.roundtrip()?;
    check(size(&scene, &right)? == FULL, "wrong fullscreen size")?;
    check(
        has(&scene, &right, State::Fullscreen),
        "no fullscreen state",
    )?;
    check(has(&scene, &right, State::Activated), "not activated")?;
    check(!has(&scene, &right, State::TiledLeft), "still called tiled")?;
    check(scene.geometry("right")? == SCREEN, "wrong geometry")?;
    // The screen changes in one step, once the client has drawn.
    check(
        scene.frame()?.as_rgba() == before.as_rgba(),
        "changed before the client drew",
    )?;
    scene.answer(&right, GREEN)?;
    all(&scene.frame()?, SCREEN, GREEN, "fullscreen")?;

    right.toplevel.unset_fullscreen();
    scene.roundtrip()?;
    check(size(&scene, &right)? == slot_size, "wrong size afterwards")?;
    check(
        !has(&scene, &right, State::Fullscreen) && has(&scene, &right, State::TiledLeft),
        "wrong states afterwards",
    )?;
    all(&scene.frame()?, SCREEN, GREEN, "before it redrew")?;
    scene.answer(&right, BLUE)?;
    check(scene.geometry("right")? == slot, "not back in its tile")?;
    check(
        scene.frame()?.as_rgba() == before.as_rgba(),
        "stale pixels after fullscreen",
    )?;
    check(
        configures(&scene, &left) == neighbour,
        "the neighbour was bothered",
    )
}

#[test]
fn the_shortcut_covers_with_a_floating_window_and_puts_it_back() -> TestResult {
    let mut scene = Scene::start("fs-floating", still())?;
    let _bar = bar(&mut scene)?;
    let note = scene.open("trellis-note")?;
    scene.answer(&note, RED)?;
    let (place, before) = (scene.geometry("trellis-note")?, scene.frame()?);

    toggle(&mut scene)?;
    check(has(&scene, &note, State::Fullscreen), "no fullscreen state")?;
    check(
        scene.frame()?.as_rgba() == before.as_rgba(),
        "changed before the client drew",
    )?;
    scene.answer(&note, GREEN)?;
    all(&scene.frame()?, SCREEN, GREEN, "fullscreen")?;

    toggle(&mut scene)?;
    all(&scene.frame()?, SCREEN, GREEN, "before it redrew")?;
    scene.answer(&note, RED)?;
    check(scene.geometry("trellis-note")? == place, "not put back")?;
    check(
        scene.frame()?.as_rgba() == before.as_rgba(),
        "stale pixels after fullscreen",
    )
}

#[test]
fn a_request_before_the_first_map_is_in_the_first_configure() -> TestResult {
    let mut scene = Scene::start("fs-first", still())?;
    let game = scene.open_with("game", |t| t.set_fullscreen(None))?;
    check(configures(&scene, &game) == 1, "more than one configure")?;
    check(size(&scene, &game)? == FULL, "wrong size")?;
    check(has(&scene, &game, State::Fullscreen), "no state")?;
    scene.answer(&game, GREEN)?;
    all(&scene.frame()?, SCREEN, GREEN, "from the start")?;

    // Unmapping forgets it, as xdg-shell resets a toplevel then.
    scene.unmap(&game)?;
    game.surface.commit();
    scene.roundtrip()?;
    check(!has(&scene, &game, State::Fullscreen), "kept over an unmap")?;
    scene.close(&game)?;

    let undecided = scene.open_with("undecided", |t| {
        t.set_fullscreen(None);
        t.unset_fullscreen();
    })?;
    check(!has(&scene, &undecided, State::Fullscreen), "taken back")?;
    expect_cover(&scene, None, "after taking it back")
}

#[test]
fn every_request_is_answered_and_maximize_changes_nothing() -> TestResult {
    let mut scene = Scene::start("fs-answers", still())?;
    let (left, right) = scene.two_tiled()?;
    let slot = size(&scene, &right)?;
    let expect_answer = |scene: &mut Scene, win: &Window, full: bool, what: &str| -> TestResult {
        let before = configures(scene, win);
        scene.roundtrip()?;
        check(
            configures(scene, win) == before + 1,
            format!("{what}: {} answers", configures(scene, win) - before),
        )?;
        check(
            has(scene, win, State::Fullscreen) == full,
            format!("{what}: wrong state"),
        )?;
        check(!has(scene, win, State::Maximized), "maximized")
    };
    right.toplevel.set_maximized();
    expect_answer(&mut scene, &right, false, "maximize")?;
    right.toplevel.unset_maximized();
    expect_answer(&mut scene, &right, false, "unmaximize")?;
    check(size(&scene, &right)? == slot, "maximize changed the size")?;
    right.toplevel.unset_fullscreen();
    expect_answer(&mut scene, &right, false, "unset while windowed")?;
    // A window in the background may not cover the screen.
    left.toplevel.set_fullscreen(None);
    expect_answer(&mut scene, &left, false, "from the background")?;
    expect_cover(&scene, None, "a background request")?;
    let note = scene.open("trellis-note")?;
    right.toplevel.set_fullscreen(None);
    expect_answer(&mut scene, &right, false, "from under a note")?;
    expect_cover(&scene, None, "a request from under a note")?;
    scene.close(&note)?;
    right.toplevel.set_fullscreen(None);
    expect_answer(&mut scene, &right, true, "set")?;
    right.toplevel.set_fullscreen(None);
    expect_answer(&mut scene, &right, true, "set again")
}

#[test]
fn the_pointer_reaches_the_window_where_the_bar_was() -> TestResult {
    let mut scene = Scene::start("fs-pointer", still())?;
    let (shown_bar, bar_at) = bar(&mut scene)?;
    let win = scene.open("video")?;
    scene.answer(&win, RED)?;
    let pill = (0..OUT_W)
        .map(f64::from)
        .find(|x| {
            hit_test_bar_tag(
                *x,
                5.0,
                trellis_proto::config::BarEdge::Top,
                bar_at.height,
                OUT_H,
            ) == Some(2)
        })
        .ok_or("no pill")?;
    point(&mut scene, pill, 5.0)?;
    expect_pointer(&scene, &shown_bar.surface, (pill, 5.0), "windowed")?;

    go_fullscreen(&mut scene, &win, GREEN)?;
    click(&mut scene, pill, 5.0)?;
    expect_pointer(&scene, &win.surface, (pill, 5.0), "fullscreen")?;
    let tags = |scene: &Scene| -> Result<_, Box<dyn std::error::Error>> {
        let wm = scene.server()?.wm_state();
        Ok(wm.outputs.first().map(|o| o.selected_tags))
    };
    check(tags(&scene)? == Some(1), "a hidden tag pill was clicked")?;

    toggle(&mut scene)?;
    click(&mut scene, pill, 5.0)?;
    check(tags(&scene)? == Some(2), "the pill is dead afterwards")
}

#[test]
fn overlays_stay_above_and_quiet_top_surfaces_go_below() -> TestResult {
    let mut scene = Scene::start("fs-layers", still())?;
    let win = scene.open("video")?;
    scene.answer(&win, RED)?;
    let quiet = KeyboardInteractivity::None;
    let widget = panel(&mut scene, "widget", Layer::Top, quiet, (300, 300), WHITE)?;
    let corner = |scene: &Scene| -> Result<_, Box<dyn std::error::Error>> {
        Ok(scene.frame()?.get_pixel(20, 20))
    };
    check(corner(&scene)? == Some(argb_to_rgba(WHITE)), "no widget")?;
    go_fullscreen(&mut scene, &win, GREEN)?;
    point(&mut scene, 20.0, 20.0)?;
    expect_pointer(&scene, &win.surface, (20.0, 20.0), "over the widget")?;

    let cards = panel(&mut scene, "cards", Layer::Overlay, quiet, (200, 200), BLUE)?;
    check(corner(&scene)? == Some(argb_to_rgba(BLUE)), "cards hidden")?;
    point(&mut scene, 21.0, 20.0)?;
    expect_pointer(&scene, &cards.surface, (21.0, 20.0), "on the cards")?;
    cards.surface.destroy();
    scene.roundtrip()?;

    // A launcher or the chat panel: on `top`, but it takes the keyboard.
    let keyboard = KeyboardInteractivity::Exclusive;
    let menu = panel(&mut scene, "menu", Layer::Top, keyboard, (100, 100), YELLOW)?;
    check(corner(&scene)? == Some(argb_to_rgba(YELLOW)), "menu hidden")?;
    point(&mut scene, 22.0, 20.0)?;
    expect_pointer(&scene, &menu.surface, (22.0, 20.0), "on the menu")?;
    expect_cover(&scene, Some("video"), "with a menu open")?;
    menu.surface.destroy();
    scene.roundtrip()?;

    toggle(&mut scene)?;
    scene.answer(&win, RED)?;
    check(corner(&scene)? == Some(argb_to_rgba(WHITE)), "widget gone")?;
    point(&mut scene, 23.0, 20.0)?;
    expect_pointer(&scene, &widget.surface, (23.0, 20.0), "on the widget")
}

#[test]
fn a_client_with_its_own_size_lies_centred_on_black() -> TestResult {
    let mut scene = Scene::start("fs-size", still())?;
    let _bar = bar(&mut scene)?;
    let (_left, right) = scene.two_tiled()?;
    right.toplevel.set_fullscreen(None);
    scene.roundtrip()?;
    let (serial, ..) = scene.latest_configure(&right)?;
    right.xdg.ack_configure(serial);
    scene.draw(&right, (640, 480), GREEN)?;
    let fb = scene.frame()?;
    let middle = Rect {
        x: 320,
        y: 120,
        width: 640,
        height: 480,
    };
    all(&fb, middle, GREEN, "the client")?;
    let (not_black, _) = wrong_pixels(&fb, SCREEN, BLACK)?;
    check(not_black == 640 * 480, format!("{not_black} not black"))?;
    point(&mut scene, 330.0, 125.0)?;
    expect_pointer(&scene, &right.surface, (10.0, 5.0), "in the middle")?;
    point(&mut scene, 5.0, 5.0)?;
    check(scene.client.pointer_at.is_none(), "pointer on the black")?;

    scene.draw(&right, (1600, 900), BLUE)?;
    all(&scene.frame()?, SCREEN, BLUE, "a client that is too large")
}

#[test]
fn a_new_or_focused_tiled_window_ends_fullscreen() -> TestResult {
    let mut scene = Scene::start("fs-new", still())?;
    let (_left, right) = scene.two_tiled()?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    key(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    check(!has(&scene, &right, State::Fullscreen), "still fullscreen")?;
    scene.answer(&right, BLUE)?;
    let fb = scene.frame()?;
    expect_fill(&fb, scene.geometry("left")?, RED, "the focused window")?;
    expect_fill(&fb, scene.geometry("right")?, BLUE, "the other one")?;

    key(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    let new = scene.open("new")?;
    scene.answer(&new, RED)?;
    check(!has(&scene, &right, State::Fullscreen), "covers a new one")?;
    expect_cover(&scene, None, "with a new window")
}

#[test]
fn a_new_floating_window_opens_above_and_stays_there() -> TestResult {
    let mut scene = Scene::start("fs-note", still())?;
    let (_left, right) = scene.two_tiled()?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    let note = scene.open("trellis-note")?;
    scene.answer(&note, RED)?;
    let place = scene.geometry("trellis-note")?;
    let expect_note = |scene: &Scene, when: &str| -> TestResult {
        let fb = scene.frame()?;
        expect_fill(&fb, place, RED, when)?;
        all(
            &fb,
            Rect {
                height: 20,
                ..SCREEN
            },
            GREEN,
            when,
        )?;
        expect_absent(&fb, BLUE, when)?;
        expect_cover(scene, Some("right"), when)
    };
    expect_note(&scene, "a note over the video")?;
    let (x, y) = (f64::from(place.x) + 50.0, f64::from(place.y) + 50.0);
    point(&mut scene, x, y)?;
    expect_pointer(&scene, &note.surface, (48.0, 48.0), "on the note")?;
    // The focus follows the pointer to the video, and the note is still there.
    point(&mut scene, 5.0, 5.0)?;
    expect_pointer(&scene, &right.surface, (5.0, 5.0), "on the video")?;
    check(has(&scene, &right, State::Activated), "video not focused")?;
    expect_note(&scene, "the video focused again")?;
    scene.close(&note)?;
    all(&scene.frame()?, SCREEN, GREEN, "the note closed")
}

#[test]
fn tags_leave_it_alone_and_it_can_be_sent_away() -> TestResult {
    let mut scene = Scene::start("fs-tags", still())?;
    let (left, right) = scene.two_tiled()?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    let digit = |scene: &mut Scene, mods, n| key(scene, mods, KeySymbol::Digit(n));
    digit(&mut scene, KeyModifiers::SUPER, 3)?;
    let empty = wrong_pixels(&scene.frame()?, SCREEN, 0xffff_00ff)?;
    check(empty.0 == 0, format!("tag 3 is not empty: {empty:?}"))?;
    digit(&mut scene, KeyModifiers::SUPER, 1)?;
    all(&scene.frame()?, SCREEN, GREEN, "back on tag 1")?;

    digit(&mut scene, KeyModifiers::SUPER_SHIFT, 4)?;
    scene.answer(&left, RED)?;
    expect_absent(&scene.frame()?, GREEN, "sent away")?;
    expect_cover(&scene, None, "sent away")?;
    digit(&mut scene, KeyModifiers::SUPER, 4)?;
    all(&scene.frame()?, SCREEN, GREEN, "on tag 4")?;
    expect_cover(&scene, Some("right"), "on tag 4")
}

#[test]
fn closing_or_crashing_while_fullscreen_gives_the_screen_back() -> TestResult {
    let mut scene = Scene::start("fs-close", still())?;
    let (_bar, bar_at) = bar(&mut scene)?;
    let (left, right) = scene.two_tiled()?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    scene.close(&right)?;
    // Its last frame stays, whole, until the neighbour has its new size.
    check(scene.pending()?, "nothing to wait for")?;
    all(
        &scene.frame()?,
        SCREEN,
        GREEN,
        "while the neighbour redraws",
    )?;
    scene.answer(&left, RED)?;
    let alone = scene.frame()?;
    all(&alone, bar_at, YELLOW, "the bar after closing")?;
    expect_absent(&alone, GREEN, "after closing")?;

    let (conn, queue, client) = connect(&scene.socket)?;
    let ours = (
        std::mem::replace(&mut scene.conn, conn),
        std::mem::replace(&mut scene.queue, queue),
        std::mem::replace(&mut scene.client, client),
    );
    let game = scene.open_with("game", |t| t.set_fullscreen(None))?;
    scene.answer(&game, BLUE)?;
    drop(game);
    (scene.conn, scene.queue, scene.client) = ours;
    let deadline = Instant::now() + Duration::from_secs(5);
    while cover(&scene)?.is_some() && Instant::now() < deadline {
        scene.roundtrip()?;
    }
    expect_cover(&scene, None, "after the crash")?;
    scene.answer(&left, RED)?;
    check(!scene.pending()?, "still pending after the crash")?;
    check(
        scene.frame()?.as_rgba() == alone.as_rgba(),
        "a crashed window left something behind",
    )
}

#[test]
fn the_window_follows_the_size_and_scale_of_the_output() -> TestResult {
    let mut scene = Scene::start("fs-output", still())?;
    let _bar = bar(&mut scene)?;
    let (_left, right) = scene.two_tiled()?;
    go_fullscreen(&mut scene, &right, GREEN)?;
    for (width, height, scale, logical) in [
        (1600, 1000, 1, (1600, 1000)),
        (3000, 2000, 2, (1500, 1000)),
        (1280, 720, 1, FULL),
    ] {
        let _ = scene
            .server()?
            .state_mut()
            .resize_output_scaled(width, height, scale);
        scene.roundtrip()?;
        check(
            size(&scene, &right)? == logical,
            format!("{width}x{height}@{scale}: {:?}", size(&scene, &right)?),
        )?;
        check(has(&scene, &right, State::Fullscreen), "state lost")?;
        scene.answer(&right, GREEN)?;
        let mut fb = Framebuffer::new(width, height, SENTINEL);
        scene.server()?.state().composite_shm_windows_only(&mut fb);
        let whole = Rect {
            width,
            height,
            ..SCREEN
        };
        all(&fb, whole, GREEN, "after an output change")?;
    }
    Ok(())
}

#[test]
fn the_lock_hides_it_and_blackout_and_unlocking_keep_it() -> TestResult {
    let mut scene = Scene::start("fs-lock", still())?;
    let win = scene.open("video")?;
    scene.answer(&win, RED)?;
    go_fullscreen(&mut scene, &win, GREEN)?;
    key(
        &mut scene,
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('p'),
    )?;
    all(&scene.frame()?, SCREEN, GREEN, "during blackout")?;
    key(
        &mut scene,
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('p'),
    )?;

    let qh = scene.queue.handle();
    let manager = scene.client.lock_manager.as_ref().ok_or("no lock")?;
    let lock = manager.lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "not locked")?;
    expect_absent(&scene.frame()?, GREEN, "while locked")?;
    toggle(&mut scene)?;
    lock.unlock_and_destroy();
    scene.roundtrip()?;
    all(&scene.frame()?, SCREEN, GREEN, "after unlocking")?;
    expect_cover(&scene, Some("video"), "after unlocking")
}

#[test]
fn animations_start_and_end_in_the_still_frames() -> TestResult {
    let mut config = still();
    config.theme.animations = true;
    let mut scene = Scene::start("fs-motion", config)?;
    let mut now = Instant::now();
    let mut advance = |scene: &Scene, ms: u64| -> TestResult {
        now += Duration::from_millis(ms);
        let mut server = scene.server()?;
        server.state_mut().set_motion_clock(Some(now));
        server.pump_once()?;
        drop(server);
        Ok(())
    };
    advance(&scene, 0)?;
    let (_bar, bar_at) = bar(&mut scene)?;
    let (_left, right) = scene.two_tiled_plain()?;
    for _ in 0..4 {
        advance(&scene, 1000)?;
    }
    let before = scene.frame()?;

    right.toplevel.set_fullscreen(None);
    scene.roundtrip()?;
    scene.answer(&right, GREEN)?;
    check(scene.server()?.state().motion_active(), "nothing moves")?;
    advance(&scene, 80)?;
    let half = scene.frame()?;
    let (not_green, _) = wrong_pixels(&half, SCREEN, GREEN)?;
    check(not_green > 0, "already there halfway")?;
    all(
        &half,
        scene_support::inner(tile(&before)?)?,
        GREEN,
        "halfway",
    )?;
    for _ in 0..4 {
        advance(&scene, 1000)?;
    }
    check(!scene.server()?.state().motion_active(), "never settles")?;
    all(&scene.frame()?, SCREEN, GREEN, "at the end")?;

    right.toplevel.unset_fullscreen();
    scene.roundtrip()?;
    scene.answer(&right, BLUE)?;
    advance(&scene, 80)?;
    all(&scene.frame()?, bar_at, YELLOW, "the bar on the way back")?;
    for _ in 0..4 {
        advance(&scene, 1000)?;
    }
    check(
        scene.frame()?.as_rgba() == before.as_rgba(),
        "stale pixels after the animation",
    )
}

/// The frame of the blue window in `fb`.
fn tile(fb: &Framebuffer) -> Result<Rect, Box<dyn std::error::Error>> {
    let blue = argb_to_rgba(BLUE);
    let mut found: Option<(u32, u32, u32, u32)> = None;
    for y in 0..OUT_H {
        for x in 0..OUT_W {
            if fb.get_pixel(x, y) == Some(blue) {
                let (x0, y0, x1, y1) = found.unwrap_or((x, y, x, y));
                found = Some((x0.min(x), y0.min(y), x1.max(x), y1.max(y)));
            }
        }
    }
    let (x0, y0, x1, y1) = found.ok_or("no blue window")?;
    Ok(Rect {
        x: i32::try_from(x0)?,
        y: i32::try_from(y0)?,
        width: x1 - x0 + 1,
        height: y1 - y0 + 1,
    })
}
