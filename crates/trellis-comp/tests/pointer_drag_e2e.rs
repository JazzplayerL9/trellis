//! Moving and resizing windows with the mouse, end to end: real clients against the headless
//! compositor.
//!
//! What must hold:
//! - Super and the left button moves, Super and the right one resizes; the client never hears
//!   of the click, and has no pointer meanwhile;
//! - a client's own request works for the press it holds, and for no other;
//! - a resized window follows what its client draws, and the opposite edges never move;
//! - tiles swap and share the width, and stay tiles; a fullscreen window does neither;
//! - whatever takes the window, the button or the session away ends it, with nothing left over.

mod scene_support;

use std::time::{Duration, Instant};

use scene_support::{BLUE, GREEN, RED, Scene, TestResult, Window, check, expect_fill};
use smithay::backend::input::ButtonState;
use trellis_comp::cursor::CursorShape;
use trellis_comp::wayland_headless::NodeKind;
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_pointer::Edges;
use trellis_proto::config::WindowRuleConfig;
use trellis_proto::{LayoutId, Rect, TrellisConfig};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{ResizeEdge, State};

const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
const SUPER_KEY: u32 = 125;
const ALT_KEY: u32 = 56;

fn config(animations: bool) -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = animations;
    config.theme.corner_radius_px = 0;
    config.rules.push(WindowRuleConfig {
        name: "float".to_owned(),
        app_id_regex: Some("^float".to_owned()),
        floating: Some(true),
        ..WindowRuleConfig::default()
    });
    config
}

/// A scene with one floating window, drawn.
fn floating(name: &str) -> Result<(Scene, Window, Rect), Box<dyn std::error::Error>> {
    let mut scene = Scene::start(name, config(false))?;
    let win = scene.open("float")?;
    scene.answer(&win, GREEN)?;
    let rect = scene.geometry("float")?;
    Ok((scene, win, rect))
}

fn at(rect: Rect, dx: i32, dy: i32) -> (f64, f64) {
    (f64::from(rect.x + dx), f64::from(rect.y + dy))
}

fn point(scene: &mut Scene, to: (f64, f64)) -> TestResult {
    scene.server()?.handle_pointer_absolute(to.0, to.1)?;
    scene.roundtrip()
}

fn button(scene: &mut Scene, code: u32, state: ButtonState) -> TestResult {
    scene.server()?.handle_pointer_button(code, state)?;
    scene.roundtrip()
}

fn press(scene: &mut Scene, code: u32) -> TestResult {
    button(scene, code, ButtonState::Pressed)
}

fn release(scene: &mut Scene, code: u32) -> TestResult {
    button(scene, code, ButtonState::Released)
}

fn hold_key(scene: &mut Scene, key: u32, down: bool) -> TestResult {
    scene.server()?.inject_evdev_key(key, down)?;
    scene.roundtrip()
}

/// Points at `from` and presses `code` there with Super held; Super is let go of again, which
/// must not matter.
fn super_press(scene: &mut Scene, from: (f64, f64), code: u32) -> TestResult {
    point(scene, from)?;
    hold_key(scene, SUPER_KEY, true)?;
    press(scene, code)?;
    hold_key(scene, SUPER_KEY, false)
}

fn dragging(scene: &Scene) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(scene.server()?.state().is_dragging())
}

fn cursor(scene: &Scene) -> Result<CursorShape, Box<dyn std::error::Error>> {
    Ok(scene.server()?.state().cursor_shape())
}

fn expect_at(scene: &Scene, app_id: &str, want: Rect, when: &str) -> TestResult {
    let got = scene.geometry(app_id)?;
    check(got == want, format!("{when}: {got:?}, not {want:?}"))
}

const fn moved(rect: Rect, dx: i32, dy: i32) -> Rect {
    Rect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    }
}

fn is_told_resizing(scene: &Scene, win: &Window) -> bool {
    let states = scene.client.states.get(&win.tag);
    states.is_some_and(|states| states.contains(&u32::from(State::Resizing)))
}

fn configures(scene: &Scene, win: &Window) -> usize {
    scene.client.configures.get(&win.tag).map_or(0, Vec::len)
}

/// The size of the newest configure, as the size of a frame.
fn asked(scene: &Scene, win: &Window) -> Result<(i32, i32), Box<dyn std::error::Error>> {
    let (_, w, h) = scene.latest_configure(win)?;
    Ok((w + 4, h + 4))
}

#[test]
fn super_and_left_moves_a_floating_window_and_its_client_hears_nothing() -> TestResult {
    let (mut scene, win, rect) = floating("drag-move")?;
    super_press(&mut scene, at(rect, 50, 60), LEFT)?;
    check(dragging(&scene)?, "no drag")?;
    check(cursor(&scene)? == CursorShape::Move, "the move cursor")?;
    check(
        scene.client.pointer_at.is_none(),
        "it still has the pointer",
    )?;
    let before = configures(&scene, &win);
    point(&mut scene, at(rect, 80, 100))?;
    expect_at(&scene, "float", moved(rect, 30, 40), "while moving")?;
    expect_fill(&scene.frame()?, moved(rect, 30, 40), GREEN, "while moving")?;
    // Another button does nothing, and is nobody else's either.
    press(&mut scene, MIDDLE)?;
    release(&mut scene, MIDDLE)?;
    check(dragging(&scene)?, "another button ended it")?;
    release(&mut scene, LEFT)?;
    check(!dragging(&scene)?, "still dragging")?;
    check(cursor(&scene)? == CursorShape::Arrow, "the arrow is back")?;
    check(
        scene.client.buttons.is_empty(),
        format!("the client saw {:?}", scene.client.buttons),
    )?;
    check(
        scene
            .client
            .pointer_at
            .as_ref()
            .map(|(s, x, y)| (s == &win.surface, *x, *y))
            == Some((true, 48.0, 58.0)),
        format!("pointer at {:?}", scene.client.pointer_at),
    )?;
    check(
        configures(&scene, &win) == before,
        "a move needs no configure",
    )?;
    // Afterwards the pointer moves alone, and clicks are the client's again.
    point(&mut scene, at(rect, 90, 110))?;
    expect_at(&scene, "float", moved(rect, 30, 40), "afterwards")?;
    press(&mut scene, LEFT)?;
    release(&mut scene, LEFT)?;
    check(scene.client.buttons.len() == 2, "a plain click is missing")
}

#[test]
fn a_moved_window_sticks_to_the_edges_and_stays_reachable() -> TestResult {
    let (mut scene, _win, rect) = floating("drag-snap")?;
    super_press(&mut scene, at(rect, 50, 60), LEFT)?;
    point(&mut scene, (50.0 + 7.0, 60.0 + 35.0))?;
    let got = scene.geometry("float")?;
    check(
        (got.x, got.y) == (0, 28),
        format!("not at the corner: {got:?}"),
    )?;
    point(&mut scene, (50.0 + 15.0, 60.0 + 45.0))?;
    let got = scene.geometry("float")?;
    check((got.x, got.y) == (15, 45), format!("still stuck: {got:?}"))?;
    release(&mut scene, LEFT)?;
    // Grabbed at its right end and dragged out to the left, a piece stays.
    let rect = scene.geometry("float")?;
    let width = i32::try_from(rect.width)?;
    super_press(&mut scene, at(rect, width - 5, 60), LEFT)?;
    point(&mut scene, (0.0, 300.0))?;
    release(&mut scene, LEFT)?;
    let got = scene.geometry("float")?;
    check(got.x + width == 32, format!("out of reach: {got:?}"))
}

#[test]
fn a_client_moves_its_window_only_with_a_press_it_holds() -> TestResult {
    let (mut scene, win, rect) = floating("drag-client")?;
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    point(&mut scene, at(rect, 50, 60))?;
    press(&mut scene, LEFT)?;
    let (serial, ..) = *scene.client.buttons.last().ok_or("no press")?;
    win.toplevel._move(&seat, serial.wrapping_add(7));
    scene.roundtrip()?;
    check(!dragging(&scene)?, "a serial it never got")?;
    win.toplevel._move(&seat, serial);
    scene.roundtrip()?;
    check(dragging(&scene)?, "no drag")?;
    check(
        scene.client.pointer_at.is_none(),
        "it still has the pointer",
    )?;
    point(&mut scene, at(rect, 20, 90))?;
    expect_at(&scene, "float", moved(rect, -30, 30), "while moving")?;
    release(&mut scene, LEFT)?;
    check(!dragging(&scene)?, "still dragging")?;
    win.toplevel._move(&seat, serial);
    scene.roundtrip()?;
    check(!dragging(&scene)?, "the press is over")?;
    // The seat has no button down any more: the next click is a whole one.
    scene.client.buttons.clear();
    press(&mut scene, LEFT)?;
    release(&mut scene, LEFT)?;
    let seen: Vec<bool> = scene
        .client
        .buttons
        .iter()
        .map(|(_, _, down)| *down)
        .collect();
    check(seen == [true, false], format!("the next click: {seen:?}"))
}

#[test]
fn resizing_from_the_top_left_follows_what_the_client_draws() -> TestResult {
    let (mut scene, win, rect) = floating("drag-resize")?;
    super_press(&mut scene, at(rect, 10, 10), RIGHT)?;
    check(
        cursor(&scene)? == CursorShape::ResizeNwse,
        "the corner cursor",
    )?;
    check(is_told_resizing(&scene, &win), "no resizing state")?;
    scene.answer(&win, GREEN)?;
    let before = configures(&scene, &win);
    point(&mut scene, at(rect, -30, -20))?;
    let (w, h) = (i32::try_from(rect.width)?, i32::try_from(rect.height)?);
    check(asked(&scene, &win)? == (w + 40, h + 30), "the asked size")?;
    // Until the client draws, nothing changes on screen; nor is it asked again.
    expect_at(&scene, "float", rect, "before the client drew")?;
    expect_fill(&scene.frame()?, rect, GREEN, "before the client drew")?;
    point(&mut scene, at(rect, -40, -40))?;
    check(
        configures(&scene, &win) == before + 1,
        "asked twice at once",
    )?;
    scene.answer(&win, BLUE)?;
    let grown = Rect {
        x: rect.x - 40,
        y: rect.y - 30,
        width: rect.width + 40,
        height: rect.height + 30,
    };
    expect_at(&scene, "float", grown, "after the first answer")?;
    expect_fill(&scene.frame()?, grown, BLUE, "after the first answer")?;
    // Now the position it missed.
    check(asked(&scene, &win)? == (w + 50, h + 50), "the second size")?;
    // This client rounds to a grid: the right and bottom edges stay all the same.
    let (serial, cw, ch) = scene.latest_configure(&win)?;
    win.xdg.ack_configure(serial);
    scene.draw(&win, (cw - 3, ch - 5), RED)?;
    let own = Rect {
        x: rect.x - 47,
        y: rect.y - 45,
        width: rect.width + 47,
        height: rect.height + 45,
    };
    expect_at(&scene, "float", own, "a size of its own")?;
    point(&mut scene, at(rect, 0, 0))?;
    scene.answer(&win, GREEN)?;
    release(&mut scene, RIGHT)?;
    check(!is_told_resizing(&scene, &win), "still told it is resizing")?;
    check(asked(&scene, &win)? == (w + 10, h + 10), "the last size")?;
    scene.answer(&win, GREEN)?;
    let end = Rect {
        x: rect.x - 10,
        y: rect.y - 10,
        width: rect.width + 10,
        height: rect.height + 10,
    };
    expect_at(&scene, "float", end, "at the end")?;
    check(!scene.server()?.state().drag_needs_ticks(), "left over")?;
    check(scene.client.buttons.is_empty(), "the client saw the click")
}

#[test]
fn the_answer_after_the_release_still_moves_the_right_edges() -> TestResult {
    let (mut scene, win, rect) = floating("drag-late")?;
    super_press(&mut scene, at(rect, 10, 10), RIGHT)?;
    scene.answer(&win, GREEN)?;
    point(&mut scene, at(rect, 30, 30))?;
    release(&mut scene, RIGHT)?;
    expect_at(&scene, "float", rect, "before the answer")?;
    scene.answer(&win, BLUE)?;
    let end = Rect {
        x: rect.x + 20,
        y: rect.y + 20,
        width: rect.width - 20,
        height: rect.height - 20,
    };
    expect_at(&scene, "float", end, "after the answer")?;
    expect_fill(&scene.frame()?, end, BLUE, "after the answer")
}

#[test]
fn a_client_that_never_answers_gets_its_frame_anyway() -> TestResult {
    let (mut scene, _win, rect) = floating("drag-frozen")?;
    scene
        .server()?
        .set_layout_transaction_timeout(Duration::from_millis(50));
    super_press(&mut scene, at(rect, 10, 10), RIGHT)?;
    point(&mut scene, at(rect, -10, -10))?;
    release(&mut scene, RIGHT)?;
    let end = Rect {
        x: rect.x - 20,
        y: rect.y - 20,
        width: rect.width + 20,
        height: rect.height + 20,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while scene.geometry("float")? != end {
        check(Instant::now() < deadline, "the frame never changed")?;
        scene.roundtrip()?;
    }
    check(!scene.server()?.state().drag_needs_ticks(), "left over")
}

#[test]
fn a_client_resizes_itself_within_its_limits() -> TestResult {
    let mut scene = Scene::start("drag-limits", config(false))?;
    let win = scene.open_with("float", |toplevel| {
        toplevel.set_min_size(200, 150);
        toplevel.set_max_size(700, 460);
    })?;
    scene.answer(&win, GREEN)?;
    let rect = scene.geometry("float")?;
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    for (from, to, want) in [
        ((50, 60), (1270.0, 710.0), (704, 464)),
        ((650, 420), (0.0, 0.0), (204, 154)),
    ] {
        point(&mut scene, at(rect, from.0, from.1))?;
        press(&mut scene, LEFT)?;
        let (serial, ..) = *scene.client.buttons.last().ok_or("no press")?;
        win.toplevel.resize(&seat, serial, ResizeEdge::BottomRight);
        scene.roundtrip()?;
        check(dragging(&scene)?, "no drag")?;
        point(&mut scene, to)?;
        release(&mut scene, LEFT)?;
        check(
            asked(&scene, &win)? == want,
            format!("asked {:?}", asked(&scene, &win)?),
        )?;
        scene.answer(&win, GREEN)?;
        let got = scene.geometry("float")?;
        check(
            (got.x, got.y) == (rect.x, rect.y),
            format!("it moved: {got:?}"),
        )?;
    }
    Ok(())
}

#[test]
fn a_tile_swaps_with_the_one_the_pointer_enters() -> TestResult {
    let mut scene = Scene::start("drag-swap", config(false))?;
    let (left, right) = scene.two_tiled()?;
    let (l, r) = (scene.geometry("left")?, scene.geometry("right")?);
    super_press(&mut scene, at(l, 50, 50), LEFT)?;
    point(&mut scene, at(l, 80, 80))?;
    expect_at(&scene, "left", l, "over its own tile")?;
    point(&mut scene, at(r, 80, 80))?;
    expect_at(&scene, "left", r, "over the other tile")?;
    expect_at(&scene, "right", l, "over the other tile")?;
    point(&mut scene, at(r, 90, 90))?;
    expect_at(&scene, "left", r, "further on")?;
    release(&mut scene, LEFT)?;
    if scene.pending()? {
        scene.answer(&left, RED)?;
        scene.answer(&right, BLUE)?;
    }
    expect_fill(&scene.frame()?, r, RED, "left on the right")?;
    let wm = scene.server()?.wm_state();
    check(wm.windows.iter().all(|w| !w.floating), "a tile floats")?;
    // A tiled client's own request is not granted.
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    press(&mut scene, LEFT)?;
    let (serial, ..) = *scene.client.buttons.last().ok_or("no press")?;
    left.toplevel._move(&seat, serial);
    scene.roundtrip()?;
    check(!dragging(&scene)?, "a tile dragged by its client")?;
    release(&mut scene, LEFT)
}

/// The outline of the place a dragged tile goes to.
fn outline(scene: &Scene) -> Result<Option<Rect>, Box<dyn std::error::Error>> {
    let border = scene
        .server()?
        .state()
        .scene()
        .iter()
        .rfind(|node| node.kind == NodeKind::Landing)
        .and_then(|node| node.border);
    Ok(border.map(|b| b.rect))
}

#[test]
fn an_outline_shows_where_the_next_window_opens() -> TestResult {
    let mut scene = Scene::start("next-outline", config(false))?;
    let _tiles = scene.two_tiled()?;
    let key = |scene: &mut Scene, mods, key| -> TestResult {
        let _ = scene.server()?.simulate_key(mods, key)?;
        scene.roundtrip()
    };
    let (alt, up) = (KeyModifiers::SUPER.with_alt(), KeySymbol::Up);
    key(&mut scene, alt, up)?;
    check(outline(&scene)?.is_none(), "only in a tree")?;
    // To the tree layout, by the keys.
    for _ in 0..40 {
        if scene.server()?.wm_state().outputs.first().map(|o| o.layout)
            == Some(LayoutId::literal("tree"))
        {
            break;
        }
        key(&mut scene, KeyModifiers::SUPER, KeySymbol::BracketRight)?;
    }
    key(&mut scene, alt, up)?;
    let place = outline(&scene)?.ok_or("no outline")?;
    let focused = scene.geometry("right")?;
    check(
        place.width == focused.width && place.height < focused.height && place.y == focused.y,
        "the upper half of the window in use",
    )?;
    key(&mut scene, alt, up)?;
    check(outline(&scene)?.is_none(), "taken back")
}

#[test]
fn an_outline_shows_where_a_dragged_tile_goes() -> TestResult {
    let mut scene = Scene::start("drag-outline", config(false))?;
    let _tiles = scene.two_tiled()?;
    let (l, r) = (scene.geometry("left")?, scene.geometry("right")?);
    super_press(&mut scene, at(l, 50, 50), LEFT)?;
    point(&mut scene, at(l, 55, 55))?;
    check(outline(&scene)?.is_none(), "an outline after 7 pixels")?;
    // Inside the window's own border, but not inside the thicker outline.
    let pixel = (u32::try_from(l.x + 3)?, u32::try_from(l.y + 100)?);
    let before = scene.frame()?.get_pixel(pixel.0, pixel.1);
    point(&mut scene, at(l, 80, 80))?;
    check(outline(&scene)? == Some(l), "no outline at its own place")?;
    let after = scene.frame()?.get_pixel(pixel.0, pixel.1);
    check(after != before, "the outline is not drawn")?;
    point(&mut scene, at(r, 80, 80))?;
    check(outline(&scene)? == Some(r), "no outline at the new place")?;
    release(&mut scene, LEFT)?;
    check(outline(&scene)?.is_none(), "an outline after the release")
}

#[test]
fn in_the_tree_a_tile_lands_where_it_is_let_go_of() -> TestResult {
    let mut config = config(false);
    config.tiling.default_layout = LayoutId::literal("tree");
    let mut scene = Scene::start("drag-tree", config)?;
    let (left, right) = scene.two_tiled()?;
    let (l, r) = (scene.geometry("left")?, scene.geometry("right")?);
    let middle = |of: u32| of.cast_signed() / 2;
    super_press(&mut scene, at(l, 50, 50), LEFT)?;
    point(&mut scene, at(l, 80, 80))?;
    check(outline(&scene)? == Some(l), "no outline at its own place")?;
    // Near the lower edge of the other one, but not at that of the screen.
    let below = at(r, middle(r.width), r.height.cast_signed() - 60);
    point(&mut scene, below)?;
    expect_at(&scene, "left", l, "before it is let go of")?;
    expect_at(&scene, "right", r, "before it is let go of")?;
    let shown = outline(&scene)?.ok_or("no outline over the other tile")?;
    check(shown.y > r.y && shown.width > r.width, "not the lower half")?;
    // The other one makes room, which has an outline too.
    let outlines = |scene: &Scene| -> Result<usize, Box<dyn std::error::Error>> {
        let server = scene.server()?;
        let nodes = server.state().scene();
        let count = nodes
            .iter()
            .filter(|node| node.kind == NodeKind::Landing)
            .count();
        drop(nodes);
        drop(server);
        Ok(count)
    };
    check(outlines(&scene)? == 3, "no outline for the other one")?;
    release(&mut scene, LEFT)?;
    check(outline(&scene)?.is_none(), "an outline is left over")?;
    expect_at(&scene, "left", shown, "after it was let go of")?;
    let above = scene.geometry("right")?;
    check(above.y == r.y && above.width == shown.width, "not above it")?;
    if scene.pending()? {
        scene.answer(&left, RED)?;
        scene.answer(&right, BLUE)?;
    }
    expect_fill(&scene.frame()?, shown, RED, "the lower half")?;
    // In the middle they trade places; on the way back nothing happens.
    super_press(&mut scene, at(shown, 50, 50), LEFT)?;
    let centre = at(above, middle(above.width), middle(above.height));
    point(&mut scene, centre)?;
    check(
        outline(&scene)? == Some(above),
        "not the place of the other",
    )?;
    point(&mut scene, at(shown, 60, 60))?;
    release(&mut scene, LEFT)?;
    expect_at(&scene, "left", shown, "let go of on its own tile")?;
    super_press(&mut scene, at(shown, 50, 50), LEFT)?;
    point(&mut scene, centre)?;
    release(&mut scene, LEFT)?;
    expect_at(&scene, "left", above, "traded")?;
    expect_at(&scene, "right", shown, "traded")
}

#[test]
fn a_click_at_the_edge_of_a_tile_swaps_nothing() -> TestResult {
    let mut scene = Scene::start("drag-click", config(false))?;
    let _tiles = scene.two_tiled()?;
    let (l, r) = (scene.geometry("left")?, scene.geometry("right")?);
    let edge = l.width.cast_signed() - 1;
    let gap = r.x - (l.x + l.width.cast_signed());
    super_press(&mut scene, at(l, edge, 50), LEFT)?;
    if gap < 6 {
        point(&mut scene, at(r, 1, 50))?;
    }
    release(&mut scene, LEFT)?;
    expect_at(&scene, "left", l, "after a click")
}

#[test]
fn super_and_right_on_a_tile_shares_the_width() -> TestResult {
    let mut scene = Scene::start("drag-split", config(false))?;
    let (left, right) = scene.two_tiled()?;
    let (l, r) = (scene.geometry("left")?, scene.geometry("right")?);
    // From the stack as from the master area: the divider goes where the pointer goes.
    super_press(&mut scene, at(r, 50, 50), RIGHT)?;
    check(
        cursor(&scene)? == CursorShape::ResizeEw,
        "the divider cursor",
    )?;
    point(&mut scene, at(r, 178, 300))?;
    let wider = scene.geometry("left")?;
    let by = i64::from(wider.width) - i64::from(l.width);
    check((126..=130).contains(&by), format!("128 px became {by}"))?;
    // Steps wait for the tiles; the last one does not.
    point(&mut scene, at(r, 114, 300))?;
    expect_at(&scene, "left", wider, "while the tiles redraw")?;
    release(&mut scene, RIGHT)?;
    let by = i64::from(scene.geometry("left")?.width) - i64::from(l.width);
    check((62..=66).contains(&by), format!("64 px became {by}"))?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    check(!scene.pending()?, "the tiles have answered")?;
    expect_fill(&scene.frame()?, scene.geometry("left")?, RED, "at the end")
}

#[test]
fn super_and_right_at_a_corner_moves_both_borders_of_a_tile() -> TestResult {
    let mut scene = Scene::start("drag-corner", config(false))?;
    scene.two_tiled()?;
    scene.open("third")?;
    // Which of them is the master is up to the settings; the upper one of the others is meant.
    let mut tiles = Vec::new();
    for name in ["left", "right", "third"] {
        tiles.push((scene.geometry(name)?, name));
    }
    tiles.sort_by_key(|(rect, _)| (rect.x, rect.y));
    let [
        (master, master_name),
        (upper, upper_name),
        (lower, lower_name),
    ] = *tiles
    else {
        return Err("three tiles".into());
    };
    let corner = at(upper, 10, upper.height.cast_signed() - 10);
    super_press(&mut scene, corner, RIGHT)?;
    check(
        cursor(&scene)? == CursorShape::for_edges(Edges::BOTTOM_LEFT),
        "the corner's cursor",
    )?;
    point(&mut scene, (corner.0 - 60.0, corner.1 + 40.0))?;
    release(&mut scene, RIGHT)?;
    for (name, before, wider, taller) in [
        (master_name, master, -60, 0),
        (upper_name, upper, 60, 40),
        (lower_name, lower, 60, -40),
    ] {
        let now = scene.geometry(name)?;
        let by = (
            i64::from(now.width) - i64::from(before.width),
            i64::from(now.height) - i64::from(before.height),
        );
        check(
            (by.0 - wider).abs() <= 2 && (by.1 - taller).abs() <= 2,
            format!("{name} grew by {by:?}, not by {wider}, {taller}"),
        )?;
    }
    Ok(())
}

#[test]
fn a_tile_is_never_smaller_than_its_window_can_be() -> TestResult {
    let mut scene = Scene::start("least-size", config(false))?;
    let (left, right) = scene.two_tiled()?;
    let equal = scene.geometry("left")?.width;
    // Declared later, as a program does that opens a side bar.
    let least = i32::try_from(equal)? + 60;
    right.toplevel.set_min_size(least, 0);
    right.surface.commit();
    scene.roundtrip()?;
    let wide = scene.geometry("right")?;
    check(
        wide.width.cast_signed() >= least,
        format!("{wide:?} for {least}"),
    )?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    // The border between them stops there.
    super_press(&mut scene, at(wide, 10, 10), RIGHT)?;
    point(&mut scene, at(wide, 200, 10))?;
    release(&mut scene, RIGHT)?;
    expect_at(&scene, "right", wide, "dragged")?;
    // It can be small again.
    right.toplevel.set_min_size(0, 0);
    right.surface.commit();
    scene.roundtrip()?;
    check(
        scene.geometry("right")?.width < wide.width,
        "the size was kept",
    )
}

#[test]
fn a_fullscreen_window_stays_where_it_is() -> TestResult {
    let (mut scene, win, _) = floating("drag-full")?;
    win.toplevel.set_fullscreen(None);
    scene.roundtrip()?;
    scene.answer(&win, GREEN)?;
    let screen = scene.geometry("float")?;
    for code in [LEFT, RIGHT] {
        super_press(&mut scene, (400.0, 300.0), code)?;
        check(!dragging(&scene)?, "dragging")?;
        point(&mut scene, (500.0, 400.0))?;
        release(&mut scene, code)?;
        expect_at(&scene, "float", screen, "fullscreen")?;
    }
    check(scene.client.buttons.is_empty(), "Super clicks are ours")?;
    let seat = scene.client.seat.clone().ok_or("no seat")?;
    press(&mut scene, LEFT)?;
    let (serial, ..) = *scene.client.buttons.last().ok_or("no press")?;
    win.toplevel._move(&seat, serial);
    scene.roundtrip()?;
    check(!dragging(&scene)?, "dragged by its client")
}

/// Everything that ends a drag before the button is released.
#[test]
fn a_drag_ends_with_what_it_needs() -> TestResult {
    type End = fn(&mut Scene, &Window) -> TestResult;
    let ends: [(&str, End); 9] = [
        ("lock", |scene, _| {
            let qh = scene.queue.handle();
            let manager = scene.client.lock_manager.clone().ok_or("no lock")?;
            let _lock = manager.lock(&qh, ());
            scene.roundtrip()?;
            check(scene.client.locked, "not locked")
        }),
        ("blackout", |scene, _| {
            let mut server = scene.server()?;
            server.simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
            drop(server);
            scene.roundtrip()
        }),
        ("close", Scene::close),
        ("tag switch", |scene, _| {
            let mut server = scene.server()?;
            server.simulate_key(KeyModifiers::SUPER, KeySymbol::Digit(2))?;
            drop(server);
            scene.roundtrip()
        }),
        ("fullscreen", |scene, win| {
            win.toplevel.set_fullscreen(None);
            scene.roundtrip()
        }),
        ("tiled again", |scene, _| {
            let mut server = scene.server()?;
            let id = server.wm_state().focused_window_id.ok_or("no focus")?;
            let to = trellis_proto::ai_actions::WindowMove {
                window_id: id,
                floating: Some(false),
                tag_mask: None,
                geometry: None,
                position: None,
            };
            check(server.state_mut().core.place_window(&to), "not placed")?;
            drop(server);
            scene.roundtrip()
        }),
        ("reload", |scene, _| {
            scene.server()?.freeze_spawns();
            Ok(())
        }),
        ("other terminal", |scene, _| {
            scene.server()?.state_mut().drag_loses_input();
            Ok(())
        }),
        ("output change", |scene, _| {
            scene.server()?.state_mut().resize_output(1000, 600);
            Ok(())
        }),
    ];
    for (what, end) in ends {
        for code in [LEFT, RIGHT] {
            let (mut scene, win, rect) = floating("drag-ends")?;
            super_press(&mut scene, at(rect, 10, 10), code)?;
            point(&mut scene, at(rect, 20, 20))?;
            check(dragging(&scene)?, format!("{what}: no drag"))?;
            end(&mut scene, &win)?;
            check(!dragging(&scene)?, format!("{what} did not end it"))?;
            check(
                !is_told_resizing(&scene, &win) || what == "close" || {
                    scene.roundtrip()?;
                    !is_told_resizing(&scene, &win)
                },
                format!("{what}: still told it is resizing"),
            )?;
            check(
                cursor(&scene)? == CursorShape::Arrow,
                format!("{what}: the cursor"),
            )?;
            // The button is still down and does nothing any more.
            let place = scene.geometry("float").ok();
            point(&mut scene, at(rect, 60, 60))?;
            check(
                scene.geometry("float").ok() == place,
                format!("{what}: it still moves"),
            )?;
            release(&mut scene, code)?;
            check(!dragging(&scene)?, format!("{what}: dragging again"))?;
        }
    }
    Ok(())
}

#[test]
fn blackout_forbids_no_new_drag() -> TestResult {
    let (mut scene, _win, rect) = floating("drag-dark")?;
    scene
        .server()?
        .simulate_key(KeyModifiers::SUPER_SHIFT, KeySymbol::Letter('p'))?;
    super_press(&mut scene, at(rect, 50, 60), LEFT)?;
    point(&mut scene, at(rect, 60, 70))?;
    expect_at(&scene, "float", moved(rect, 10, 10), "during blackout")?;
    // The lock ends it all the same.
    let qh = scene.queue.handle();
    let manager = scene.client.lock_manager.clone().ok_or("no lock")?;
    let _lock = manager.lock(&qh, ());
    scene.roundtrip()?;
    check(scene.client.locked, "not locked")?;
    check(!dragging(&scene)?, "the lock did not end it")
}

#[test]
fn other_modifiers_and_a_held_button_leave_the_click_to_the_client() -> TestResult {
    let (mut scene, _win, rect) = floating("drag-mods")?;
    hold_key(&mut scene, ALT_KEY, true)?;
    super_press(&mut scene, at(rect, 50, 60), LEFT)?;
    check(!dragging(&scene)?, "Super and Alt")?;
    hold_key(&mut scene, ALT_KEY, false)?;
    check(scene.client.buttons.len() == 1, "the press is missing")?;
    // The client's own click is still going on.
    super_press(&mut scene, at(rect, 50, 60), RIGHT)?;
    check(!dragging(&scene)?, "in the middle of a click")?;
    check(
        scene.client.buttons.len() == 2,
        "the second press is missing",
    )
}

#[test]
fn a_nested_session_takes_alt_for_super() -> TestResult {
    let (mut scene, _win, rect) = floating("drag-nested")?;
    scene.server()?.state_mut().use_alt_as_super(true);
    super_press(&mut scene, at(rect, 50, 60), LEFT)?;
    check(!dragging(&scene)?, "Super belongs to the outer desktop")?;
    release(&mut scene, LEFT)?;
    hold_key(&mut scene, ALT_KEY, true)?;
    press(&mut scene, LEFT)?;
    check(dragging(&scene)?, "Alt does nothing")
}

#[test]
fn a_dragged_window_does_not_lag_behind_in_an_animation() -> TestResult {
    let mut scene = Scene::start("drag-motion", config(true))?;
    let win = scene.open("float")?;
    scene.answer(&win, GREEN)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while scene.server()?.state().motion_active() {
        check(
            Instant::now() < deadline,
            "the opening animation never ends",
        )?;
        scene.roundtrip()?;
    }
    let rect = scene.geometry("float")?;
    super_press(&mut scene, at(rect, 10, 10), LEFT)?;
    point(&mut scene, at(rect, 40, 40))?;
    check(
        !scene.server()?.state().motion_active(),
        "a move is animated",
    )?;
    release(&mut scene, LEFT)?;
    let rect = scene.geometry("float")?;
    super_press(&mut scene, at(rect, 10, 10), RIGHT)?;
    scene.answer(&win, GREEN)?;
    point(&mut scene, at(rect, 40, 40))?;
    release(&mut scene, RIGHT)?;
    scene.answer(&win, GREEN)?;
    check(scene.geometry("float")? != rect, "not resized")?;
    check(
        !scene.server()?.state().motion_active(),
        "a resize is animated",
    )
}

/// `OrcaSlicer` takes any motion with a button held for a drag, and then neither selects nor
/// deselects.
#[test]
fn a_click_without_a_motion_tells_the_client_of_none() -> TestResult {
    let (mut scene, win, rect) = floating("click")?;
    point(&mut scene, at(rect, 60, 60))?;
    scene.client.pointer_moves = 0;
    scene.client.buttons.clear();
    press(&mut scene, LEFT)?;
    // It draws in answer, as a program that shows what is selected does.
    let size = asked(&scene, &win)?;
    scene.draw(&win, size, BLUE)?;
    release(&mut scene, LEFT)?;
    let told: Vec<bool> = scene.client.buttons.iter().map(|b| b.2).collect();
    assert_eq!(told, [true, false]);
    assert_eq!(scene.client.pointer_moves, 0, "nobody moved the pointer");
    // A real drag arrives.
    press(&mut scene, LEFT)?;
    point(&mut scene, at(rect, 75, 60))?;
    assert_eq!(scene.client.pointer_moves, 1);
    release(&mut scene, LEFT)?;
    assert_eq!(scene.client.pointer_moves, 1);
    Ok(())
}
