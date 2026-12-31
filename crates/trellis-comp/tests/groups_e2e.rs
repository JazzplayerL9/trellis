//! Groups of windows in one tile, end to end: real clients against the headless compositor.
//!
//! What must hold:
//! - a new window takes the tile over only once it has drawn, and the neighbour hears nothing;
//! - a tab that is shown again is drawn at the size the tile has by then;
//! - only the window with the focus is told that it is active;
//! - a dialog does not become a tab;
//! - the tabs come back after a reload.

mod scene_support;

use scene_support::{BLUE, GREEN, RED, Scene, TestResult, Window, check, expect_fill};
use trellis_comp::reload::{ReloadCheckpoint, SavedGuiApp};
use trellis_comp::{CompositorCore, KeyModifiers, KeySymbol};
use trellis_proto::{Rect, TrellisConfig};
use wayland_protocols::xdg::shell::client::xdg_toplevel::State;

const YELLOW: u32 = 0xffff_ff00;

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

/// `left`, and a group of `right` and `third` beside it with `third` shown.
fn tabbed(scene: &mut Scene) -> Result<(Window, Window, Window, Rect), Box<dyn std::error::Error>> {
    let (left, right) = scene.two_tiled()?;
    let tile = scene.geometry("right")?;
    group(scene)?;
    let third = scene.open("third")?;
    scene.answer(&third, GREEN)?;
    Ok((left, right, third, tile))
}

#[test]
fn a_new_tab_takes_the_tile_over_once_it_has_drawn() -> TestResult {
    let mut scene = start("group-open")?;
    let (left, right) = scene.two_tiled()?;
    let (beside, tile) = (scene.geometry("left")?, scene.geometry("right")?);
    group(&mut scene)?;
    let heard = configures(&scene, &left);
    let third = scene.open("third")?;
    expect_fill(&scene.frame()?, tile, BLUE, "before it has drawn")?;
    scene.answer(&third, GREEN)?;
    let frame = scene.frame()?;
    expect_fill(&frame, tile, GREEN, "the new tab")?;
    expect_fill(&frame, beside, RED, "the neighbour")?;
    check(listed(&scene)? == ["left", "third"], "a tile too many")?;
    check(configures(&scene, &left) == heard, "the neighbour was told")?;
    check(is_active(&scene, &third), "the new tab is not active")?;
    check(!is_active(&scene, &right), "the hidden tab is active")?;

    next_tab(&mut scene)?;
    expect_fill(&scene.frame()?, tile, BLUE, "the first tab again")?;
    check(is_active(&scene, &right), "shown, but not active")?;
    check(!is_active(&scene, &third), "hidden, but active")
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
    let (_left, right, third, tile) = tabbed(&mut scene)?;
    scene.unmap(&third)?;
    scene.close(&third)?;
    if scene.pending()? {
        scene.answer(&right, BLUE)?;
    }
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
    let (_left, right) = scene.two_tiled()?;
    let tile = scene.geometry("right")?;
    group(&mut scene)?;
    let (_, width, height) = scene.latest_configure(&right)?;
    let heard = configures(&scene, &right);
    // As `wl-copy` does at each copy in a terminal.
    let brief = scene.open("brief")?;
    expect_fill(&scene.frame()?, tile, BLUE, "while it is open")?;
    scene.close(&brief)?;
    expect_fill(&scene.frame()?, tile, BLUE, "after it")?;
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

#[test]
fn a_group_comes_back_after_a_reload() -> TestResult {
    let mut scene = start("group-save")?;
    let (_left, _right, _third, tile) = tabbed(&mut scene)?;
    let ids: Vec<u64> = scene.server()?.state().core.windows_with_tabs();
    check(ids.len() == 3, format!("{ids:?}"))?;
    let as_app = |core: &CompositorCore, slot_index: usize, id: u64| {
        core.window_summary(id).map(|window| SavedGuiApp {
            app_id: window.app_id,
            argv: vec!["true".to_owned()],
            cwd: None,
            slot_index,
            tag_mask: window.tag_mask,
            floating: false,
            place: None,
            share: core.tile_share(id),
            tab: core.saved_tab(id),
            focused: core.focused_window_id() == Some(id),
            pid: None,
        })
    };
    let mut apps = Vec::new();
    for (slot, id) in ids.into_iter().enumerate() {
        apps.extend(as_app(&scene.server()?.state().core, slot, id));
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
