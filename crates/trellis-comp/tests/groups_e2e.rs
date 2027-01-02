//! Groups of windows in one tile, end to end: real clients against the headless compositor.
//!
//! What must hold:
//! - a new window takes the tile over only once it has drawn, and the neighbour hears nothing;
//! - a tab that is shown again is drawn at the size the tile has by then;
//! - only the window with the focus is told that it is active;
//! - a dialog does not become a tab;
//! - the tabs come back after a reload.

mod scene_support;

use scene_support::{BLUE, GREEN, RED, Scene, TestResult, Window, check, expect_fill, expect_same};
use smithay::backend::input::{AxisSource, ButtonState};
use trellis_comp::reload::{ReloadCheckpoint, SavedGuiApp};
use trellis_comp::scroll::{Scroll, ScrollStep};
use trellis_comp::tags::TagMask;
use trellis_comp::wayland_headless::NodeKind;
use trellis_comp::{CompositorCore, KeyModifiers, KeySymbol};
use trellis_proto::{LayoutId, Rect, TrellisConfig};
use wayland_protocols::xdg::shell::client::xdg_toplevel::State;

const YELLOW: u32 = 0xffff_ff00;
const LEFT: u32 = 0x110;
const MIDDLE: u32 = 0x112;

fn start(name: &str) -> Result<Scene, Box<dyn std::error::Error>> {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    Scene::start(name, config)
}

fn chord(scene: &mut Scene, mods: KeyModifiers, key: KeySymbol) -> TestResult {
    let _ = scene.server()?.simulate_key(mods, key)?;
    scene.roundtrip()
}

fn group(scene: &mut Scene) -> TestResult {
    chord(scene, KeyModifiers::SUPER, KeySymbol::Letter('g'))
}

fn next_tab(scene: &mut Scene) -> TestResult {
    chord(scene, KeyModifiers::SUPER, KeySymbol::PageDown)
}

fn is_active(scene: &Scene, win: &Window) -> bool {
    let states = scene.client.states.get(&win.tag);
    states.is_some_and(|states| states.contains(&u32::from(State::Activated)))
}

fn configures(scene: &Scene, win: &Window) -> usize {
    scene.client.configures.get(&win.tag).map_or(0, Vec::len)
}

fn listed(scene: &Scene) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let windows = scene.server()?.wm_state().windows;
    Ok(windows.into_iter().map(|w| w.app_id).collect())
}

/// `left`, and beside it `right`, a group of one, with the place it has under its strip.
fn grouped(scene: &mut Scene) -> Result<(Window, Window, Rect), Box<dyn std::error::Error>> {
    let (left, right) = scene.two_tiled()?;
    group(scene)?;
    scene.answer(&right, BLUE)?;
    let tile = scene.geometry("right")?;
    Ok((left, right, tile))
}

/// `left`, and a group of `right` and `third` beside it with `third` shown.
fn tabbed(scene: &mut Scene) -> Result<(Window, Window, Window, Rect), Box<dyn std::error::Error>> {
    let (left, right, tile) = grouped(scene)?;
    let third = scene.open("third")?;
    scene.answer(&third, GREEN)?;
    Ok((left, right, third, tile))
}

#[test]
fn a_new_tab_takes_the_tile_over_once_it_has_drawn() -> TestResult {
    let mut scene = start("group-open")?;
    let (left, right, tile) = grouped(&mut scene)?;
    let beside = scene.geometry("left")?;
    check(
        (tile.y, tile.height) == (beside.y + 28, beside.height - 28),
        "no room for the strip",
    )?;
    let heard = configures(&scene, &left);
    let third = scene.open("third")?;
    expect_fill(&scene.frame()?, tile, BLUE, "before it has drawn")?;
    scene.answer(&third, GREEN)?;
    let frame = scene.frame()?;
    expect_fill(&frame, tile, GREEN, "the new tab")?;
    expect_fill(&frame, beside, RED, "the neighbour")?;
    check(listed(&scene)? == ["left", "third"], "a tile too many")?;
    let wm = scene.server()?.wm_state();
    let hidden = wm.hidden_tabs.first().ok_or("no hidden tab")?;
    check(
        hidden.app_id == "right" && hidden.geometry == tile && hidden.pid.is_some(),
        format!("{hidden:?}"),
    )?;
    check(configures(&scene, &left) == heard, "the neighbour was told")?;
    check(is_active(&scene, &third), "the new tab is not active")?;
    check(!is_active(&scene, &right), "the hidden tab is active")?;

    next_tab(&mut scene)?;
    expect_fill(&scene.frame()?, tile, BLUE, "the first tab again")?;
    check(is_active(&scene, &right), "shown, but not active")?;
    check(!is_active(&scene, &third), "hidden, but active")
}

#[test]
fn with_animations_a_tab_is_there_at_once() -> TestResult {
    let mut scene = start("group-motion")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let mut config = TrellisConfig::default();
    config.theme.corner_radius_px = 0;
    // So long that a frame in between is sure to show it.
    config.theme.animation_ms = 500;
    scene.server()?.state_mut().core.apply_config(config)?;
    let _ = scene.frame()?;
    std::thread::sleep(std::time::Duration::from_millis(600));
    let _ = scene.frame()?;
    for color in [BLUE, GREEN] {
        next_tab(&mut scene)?;
        expect_fill(&scene.frame()?, tile, color, "right after the switch")?;
        check(!scene.server()?.state().motion_active(), "something moves")?;
    }
    Ok(())
}

#[test]
fn a_tab_shown_again_has_the_size_of_its_tile() -> TestResult {
    let mut scene = start("group-size")?;
    let (left, right, third, tile) = tabbed(&mut scene)?;
    scene.close(&left)?;
    scene.answer(&third, GREEN)?;
    let wide = scene.geometry("third")?;
    check(wide.width > tile.width, "the tile did not grow")?;
    next_tab(&mut scene)?;
    check(scene.geometry("right")? == wide, "another place")?;
    scene.answer(&right, BLUE)?;
    expect_fill(&scene.frame()?, wide, BLUE, "at the new size")
}

#[test]
fn closing_the_shown_tab_uncovers_the_other() -> TestResult {
    let mut scene = start("group-close")?;
    let (_left, right, third, _) = tabbed(&mut scene)?;
    scene.unmap(&third)?;
    scene.close(&third)?;
    // The strip is gone with the group.
    scene.answer(&right, BLUE)?;
    let tile = scene.geometry("right")?;
    check(
        tile.y == scene.geometry("left")?.y,
        "room is left for a strip",
    )?;
    expect_fill(&scene.frame()?, tile, BLUE, "after closing")?;
    check(is_active(&scene, &right), "without the focus")?;
    // One window is no group: the next one opens beside it.
    let _fourth = scene.open("fourth")?;
    check(
        listed(&scene)? == ["left", "right", "fourth"],
        format!("{:?}", listed(&scene)?),
    )
}

#[test]
fn a_window_that_never_draws_changes_nothing() -> TestResult {
    let mut scene = start("group-copy")?;
    let (_left, right, tile) = grouped(&mut scene)?;
    let (_, width, height) = scene.latest_configure(&right)?;
    let heard = configures(&scene, &right);
    // As `wl-copy` does at each copy in a terminal. Neither the window nor the tabs above it, nor
    // anything else, is another picture, however long it takes.
    let before = scene.frame()?;
    expect_fill(&before, tile, BLUE, "before it")?;
    let brief = scene.open("brief")?;
    let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < end {
        scene.roundtrip()?;
        expect_same(&scene.frame()?, &before, "while it is open")?;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    scene.close(&brief)?;
    for _ in 0..3 {
        scene.roundtrip()?;
        expect_same(&scene.frame()?, &before, "after it")?;
    }
    check(is_active(&scene, &right), "the focus is gone")?;
    // On a slow computer it may hear that it was out of use for a moment, but no new size.
    let told = scene.client.configures.get(&right.tag);
    let mut later = told.into_iter().flatten().skip(heard);
    check(
        later.all(|&(_, w, h)| (w, h) == (width, height)),
        "the tab was resized",
    )?;
    let _third = scene.open("third")?;
    check(listed(&scene)? == ["left", "third"], "the group is gone")
}

fn click(scene: &mut Scene, (x, y): (i32, i32), code: u32) -> TestResult {
    {
        let mut server = scene.server()?;
        server.handle_pointer_absolute(f64::from(x), f64::from(y))?;
        server.handle_pointer_button(code, ButtonState::Pressed)?;
        server.handle_pointer_button(code, ButtonState::Released)?;
        drop(server);
    }
    scene.roundtrip()
}

fn scroll(scene: &mut Scene, source: AxisSource, pixels: f64, v120: Option<f64>) -> TestResult {
    let step = Scroll {
        horizontal: ScrollStep::default(),
        vertical: ScrollStep {
            pixels: Some(pixels),
            v120,
        },
        source,
    };
    scene.server()?.handle_pointer_axis(&step)?;
    scene.roundtrip()
}

/// A place on the first and on the second of two tabs above `tile`, beside the titles.
fn two_tabs(tile: Rect) -> Result<[(i32, i32); 2], Box<dyn std::error::Error>> {
    let half = i32::try_from(tile.width / 2)?;
    let y = tile.y - 28 + 12;
    Ok([(tile.x + 3, y), (tile.x + half + 5, y)])
}

#[test]
fn the_strip_shows_which_tab_is_seen() -> TestResult {
    let mut scene = start("group-strip")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let [first, second] = two_tabs(tile)?;
    let colors = |scene: &Scene| -> Result<_, Box<dyn std::error::Error>> {
        let frame = scene.frame()?;
        let at = |(x, y): (i32, i32)| -> Result<_, std::num::TryFromIntError> {
            Ok(frame.get_pixel(u32::try_from(x)?, u32::try_from(y)?))
        };
        Ok((at(first)?, at(second)?))
    };
    let (waiting, shown) = colors(&scene)?;
    check(waiting != shown, "both tabs look alike")?;
    next_tab(&mut scene)?;
    check(colors(&scene)? == (shown, waiting), "the strip is old")?;
    // Fullscreen there is none.
    let id = scene.server()?.state().core.focused_window_id();
    let id = id.ok_or("nothing has the focus")?;
    let strip = scene.server()?.state().core.tab_strip_of(id);
    check(strip.is_some_and(|strip| strip.y == tile.y - 28), "where")?;
    chord(
        &mut scene,
        KeyModifiers::SUPER_SHIFT,
        KeySymbol::Letter('f'),
    )?;
    let covered = scene.server()?.state().core.is_fullscreen(id);
    let strip = scene.server()?.state().core.tab_strip_of(id);
    check(!covered || strip.is_none(), "tabs over a fullscreen window")
}

#[test]
fn a_click_shows_a_tab_and_the_middle_button_closes_it() -> TestResult {
    let mut scene = start("group-click")?;
    let (left, right, third, tile) = tabbed(&mut scene)?;
    let [first, second] = two_tabs(tile)?;
    // From another window, so that the click takes the keyboard, too.
    let beside = scene.geometry("left")?;
    click(&mut scene, (beside.x + 50, beside.y + 50), LEFT)?;
    check(is_active(&scene, &left), "the click went elsewhere")?;
    click(&mut scene, first, LEFT)?;
    check(listed(&scene)? == ["left", "right"], "the first tab")?;
    check(is_active(&scene, &right), "the first tab has no focus")?;
    expect_fill(&scene.frame()?, tile, BLUE, "after the click")?;
    // Pressed on it but let go elsewhere, nothing closes.
    {
        let mut server = scene.server()?;
        server.handle_pointer_absolute(f64::from(second.0), f64::from(second.1))?;
        server.handle_pointer_button(MIDDLE, ButtonState::Pressed)?;
        server.handle_pointer_absolute(f64::from(first.0), f64::from(first.1))?;
        server.handle_pointer_button(MIDDLE, ButtonState::Released)?;
        drop(server);
    }
    scene.roundtrip()?;
    check(
        scene.client.asked_to_close.is_empty(),
        "closed all the same",
    )?;
    click(&mut scene, second, MIDDLE)?;
    check(
        scene.client.asked_to_close == [third.tag],
        format!("{:?}", scene.client.asked_to_close),
    )?;
    check(listed(&scene)? == ["left", "right"], "it was shown")
}

#[test]
fn the_wheel_goes_through_the_tabs_and_stops_at_the_ends() -> TestResult {
    let mut scene = start("group-wheel")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let [first, _] = two_tabs(tile)?;
    scene
        .server()?
        .handle_pointer_absolute(f64::from(first.0), f64::from(first.1))?;
    let wheel = |scene: &mut Scene, way: f64| {
        scroll(scene, AxisSource::Wheel, way * 15.0, Some(way * 120.0))
    };
    wheel(&mut scene, 1.0)?;
    check(listed(&scene)? == ["left", "third"], "past the last")?;
    for _ in 0..2 {
        wheel(&mut scene, -1.0)?;
        check(listed(&scene)? == ["left", "right"], "up is back")?;
    }
    // Two fingers: a short way is not enough, a longer one is.
    scroll(&mut scene, AxisSource::Finger, 25.0, None)?;
    check(listed(&scene)? == ["left", "right"], "too soon")?;
    scroll(&mut scene, AxisSource::Finger, 25.0, None)?;
    check(listed(&scene)? == ["left", "third"], "down is on")?;
    check(scene.client.scrolls.is_empty(), "a window heard of it")
}

#[test]
fn a_dialog_of_a_tab_floats_above_it() -> TestResult {
    let mut scene = start("group-dialog")?;
    let (_left, _right, third, _) = tabbed(&mut scene)?;
    let dialog = scene.open_with("dialog", |top| top.set_parent(Some(&third.toplevel)))?;
    let (serial, ..) = scene.latest_configure(&dialog)?;
    dialog.xdg.ack_configure(serial);
    scene.draw(&dialog, (200, 150), YELLOW)?;
    let windows = scene.server()?.wm_state().windows;
    let floating = |name: &str| {
        windows
            .iter()
            .find(|w| w.app_id == name)
            .map(|w| w.floating)
    };
    check(floating("dialog") == Some(true), "the dialog is a tab")?;
    check(floating("third") == Some(false), "its window is hidden")
}

/// Window `id` as a program to start again after a reload.
fn saved_app(core: &CompositorCore, slot_index: usize, id: u64) -> Option<SavedGuiApp> {
    core.window_summary(id).map(|window| SavedGuiApp {
        app_id: window.app_id,
        argv: vec!["true".to_owned()],
        cwd: None,
        slot_index,
        tag_mask: window.tag_mask,
        floating: false,
        place: None,
        fullscreen: false,
        share: core.tile_share(id),
        tab: core.saved_tab(id),
        focused: core.focused_window_id() == Some(id),
        pid: None,
    })
}

#[test]
fn a_group_comes_back_after_a_reload() -> TestResult {
    let mut scene = start("group-save")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let ids: Vec<u64> = scene.server()?.state().core.windows_with_tabs();
    check(ids.len() == 3, format!("{ids:?}"))?;
    let mut apps = Vec::new();
    for (slot, id) in ids.into_iter().enumerate() {
        apps.extend(saved_app(&scene.server()?.state().core, slot, id));
    }
    let saved = scene.server()?.build_reload_checkpoint();
    let loaded = ReloadCheckpoint::new(
        saved.selected_tags,
        saved.layout,
        saved.mfact,
        saved.nmaster,
        false,
        false,
        Vec::new(),
        apps,
        saved.per_tag_layouts,
    );
    // As it is written to the file and read again.
    let loaded: ReloadCheckpoint = serde_json::from_str(&serde_json::to_string(&loaded)?)?;
    drop(scene);

    let mut scene = start("group-load")?;
    scene.server()?.apply_reload_checkpoint(&loaded);
    let mut back = Vec::new();
    for (name, color) in [("third", GREEN), ("left", RED), ("right", BLUE)] {
        back.push((scene.open(name)?, color));
    }
    check(
        listed(&scene)? == ["left", "third"],
        format!("{:?}", listed(&scene)?),
    )?;
    for (win, color) in &back {
        if configures(&scene, win) > 0 && scene.latest_configure(win)?.1 > 0 {
            scene.answer(win, *color)?;
        }
    }
    expect_fill(&scene.frame()?, tile, GREEN, "the tab that was shown")?;
    next_tab(&mut scene)?;
    check(
        listed(&scene)? == ["left", "right"],
        "the other tab is lost",
    )
}

fn pointer(scene: &mut Scene, (x, y): (i32, i32)) -> TestResult {
    scene
        .server()?
        .handle_pointer_absolute(f64::from(x), f64::from(y))?;
    scene.roundtrip()
}

fn left(scene: &mut Scene, state: ButtonState) -> TestResult {
    scene.server()?.handle_pointer_button(LEFT, state)?;
    scene.roundtrip()
}

/// The names of the tabs in the group of the window `name`.
fn tab_names(scene: &Scene, name: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let server = scene.server()?;
    let wm = server.wm_state();
    let core = &server.state().core;
    let id = wm.windows.iter().find(|w| w.app_id == name).map(|w| w.id);
    let names = id.and_then(|id| core.tabs_of(id)).map(|(all, _)| {
        let name = |&tab: &u64| core.window_app_id(tab).unwrap_or_default().to_owned();
        all.iter().map(name).collect()
    });
    drop(server);
    Ok(names.unwrap_or_default())
}

#[test]
fn a_tab_is_dragged_along_its_strip_and_off_it() -> TestResult {
    let mut scene = start("group-drag-tab")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let [first, second] = two_tabs(tile)?;
    // A click that shakes moves nothing.
    pointer(&mut scene, second)?;
    left(&mut scene, ButtonState::Pressed)?;
    pointer(&mut scene, (second.0 - 5, second.1 + 5))?;
    left(&mut scene, ButtonState::Released)?;
    check(tab_names(&scene, "third")? == ["right", "third"], "moved")?;

    pointer(&mut scene, second)?;
    left(&mut scene, ButtonState::Pressed)?;
    pointer(&mut scene, first)?;
    let now = tab_names(&scene, "third")?;
    check(now == ["third", "right"], format!("{now:?}"))?;
    // Off the strip: the window is a tile of its own, still held.
    pointer(&mut scene, (first.0, tile.y + 200))?;
    check(tab_names(&scene, "third")?.is_empty(), "still a tab")?;
    let mut all = listed(&scene)?;
    all.sort();
    check(all == ["left", "right", "third"], format!("{all:?}"))?;
    check(scene.server()?.state().is_dragging(), "it was let go of")?;
    left(&mut scene, ButtonState::Released)?;
    check(!scene.server()?.state().is_dragging(), "it is still held")
}

#[test]
fn a_tile_dropped_on_the_tabs_becomes_one() -> TestResult {
    let mut scene = start("group-drop")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let beside = scene.geometry("left")?;
    let [first, _] = two_tabs(tile)?;
    let from = (beside.x + 100, beside.y + 300);
    let lift = |scene: &mut Scene| -> TestResult {
        pointer(scene, from)?;
        scene.server()?.inject_evdev_key(125, true)?;
        left(scene, ButtonState::Pressed)?;
        pointer(scene, (from.0 + 20, from.1))
    };
    // Over the window of the group nothing moves until the button is let go of.
    lift(&mut scene)?;
    pointer(&mut scene, (tile.x + 100, tile.y + 200))?;
    check(scene.geometry("left")? == beside, "swapped too early")?;
    left(&mut scene, ButtonState::Released)?;
    let swapped = scene.geometry("left")?;
    check(swapped.x > beside.x, "not swapped")?;
    // Back again, for the other half.
    scene.server()?.inject_evdev_key(125, false)?;
    pointer(&mut scene, (swapped.x + 100, swapped.y + 300))?;
    scene.server()?.inject_evdev_key(125, true)?;
    left(&mut scene, ButtonState::Pressed)?;
    pointer(&mut scene, (beside.x + 100, beside.y + 300))?;
    left(&mut scene, ButtonState::Released)?;
    check(scene.geometry("left")? == beside, "not back")?;

    lift(&mut scene)?;
    pointer(&mut scene, (tile.x + 100, tile.y + 200))?;
    pointer(&mut scene, (first.0 + 200, first.1))?;
    left(&mut scene, ButtonState::Released)?;
    scene.server()?.inject_evdev_key(125, false)?;
    let now = tab_names(&scene, "left")?;
    check(now == ["right", "left", "third"], format!("{now:?}"))?;
    check(listed(&scene)? == ["left"], "not one tile")
}

/// The place the outline shows, and whether it is above every floating window.
fn outline(scene: &Scene) -> Result<Option<(Rect, bool)>, Box<dyn std::error::Error>> {
    let server = scene.server()?;
    let drawn: Vec<_> = server
        .state()
        .scene()
        .iter()
        .map(|node| (node.kind, node.border.as_ref().map(|border| border.rect)))
        .collect();
    drop(server);
    let place = |kind| drawn.iter().rposition(|node| node.0 == kind);
    let above = place(NodeKind::Landing) > place(NodeKind::Floating);
    let landing = drawn.iter().find(|node| node.0 == NodeKind::Landing);
    Ok(landing.and_then(|node| node.1).map(|rect| (rect, above)))
}

#[test]
fn a_floating_window_let_go_of_on_the_tabs_becomes_one() -> TestResult {
    let mut scene = start("group-drop-floating")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let loose = scene.open("loose")?;
    scene.answer(&loose, YELLOW)?;
    {
        let mut server = scene.server()?;
        let core = &mut server.state_mut().core;
        let id = core.focused_window_id().ok_or("no focus")?;
        let floats = core.lift_tab(id) && core.toggle_floating();
        drop(server);
        check(floats, "not floating")?;
    }
    scene.roundtrip()?;
    let frame = scene.geometry("loose")?;
    let [first, _] = two_tabs(tile)?;
    let held = (frame.x + 40, frame.y + 40);
    pointer(&mut scene, held)?;
    scene.server()?.inject_evdev_key(125, true)?;
    left(&mut scene, ButtonState::Pressed)?;
    pointer(&mut scene, (held.0 + 30, held.1 + 30))?;
    check(outline(&scene)?.is_none(), "an outline away from tabs")?;
    pointer(&mut scene, (first.0 + 200, first.1))?;
    let (place, above) = outline(&scene)?.ok_or("no outline on the tabs")?;
    check(above, "the window hides the outline")?;
    check(place.width < tile.width / 2, format!("{place:?}"))?;
    left(&mut scene, ButtonState::Released)?;
    scene.server()?.inject_evdev_key(125, false)?;
    let now = tab_names(&scene, "loose")?;
    check(now == ["right", "loose", "third"], format!("{now:?}"))?;
    check(!scene.server()?.state().is_dragging(), "still held")?;
    check(outline(&scene)?.is_none(), "an outline is left")
}

/// As on a real desktop: a group of terminals in view, and on another workspace a tree of three
/// windows of one browser, which come back in their order but after the workspace was looked at.
#[test]
fn the_tree_of_another_workspace_comes_back_after_a_reload() -> TestResult {
    for early in [false, true] {
        let mut scene = start("tree-save")?;
        let _terms = tabbed(&mut scene)?;
        let third = TagMask::from_tag(3).ok_or("no tag 3")?;
        scene.server()?.state_mut().core.view_tags(third);
        scene
            .server()?
            .state_mut()
            .core
            .set_layout(LayoutId::literal("tree"));
        for _ in 0..3 {
            let win = scene.open("brave-browser")?;
            scene.answer(&win, RED)?;
        }
        scene.server()?.state_mut().core.adjust_mfact(0.2);
        let places = |scene: &Scene| -> Result<Vec<Rect>, Box<dyn std::error::Error>> {
            let all = scene.server()?.wm_state().windows;
            let mine = all.into_iter().filter(|w| w.app_id == "brave-browser");
            Ok(mine.map(|w| w.geometry).collect())
        };
        let before = places(&scene)?;
        scene.server()?.state_mut().core.view_tags(TagMask::TAG_ONE);
        let (loaded, ids) = {
            let server = scene.server()?;
            let core = &server.state().core;
            (server.build_reload_checkpoint(), core.windows_with_tabs())
        };
        let mut loaded = loaded;
        loaded.terminals.clear();
        loaded.apps.clear();
        for (slot, id) in ids.into_iter().enumerate() {
            let app = saved_app(&scene.server()?.state().core, slot, id);
            let first = !loaded.apps.iter().any(|app| app.app_id == "brave-browser");
            loaded.apps.extend(app.map(|mut app| {
                if first && app.app_id == "brave-browser" {
                    // One process has all of them, as with a real browser.
                    app.pid = i32::try_from(std::process::id()).ok();
                }
                app
            }));
        }
        let loaded: ReloadCheckpoint = serde_json::from_str(&serde_json::to_string(&loaded)?)?;
        drop(scene);

        let mut scene = start("tree-load")?;
        scene.server()?.apply_reload_checkpoint(&loaded);
        if early {
            scene.server()?.state_mut().core.view_tags(third);
        }
        for name in [
            "brave-browser",
            "brave-browser",
            "brave-browser",
            "left",
            "right",
            "third",
        ] {
            let win = scene.open(name)?;
            scene.answer(&win, RED)?;
        }
        scene.server()?.state_mut().core.view_tags(third);
        let after = places(&scene)?;
        check(after == before, format!("{early}: {before:?} {after:?}"))?;
    }
    Ok(())
}
