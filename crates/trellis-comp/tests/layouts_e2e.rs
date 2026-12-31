//! Tiling layouts end to end: real clients against the headless compositor.
//!
//! What must hold:
//! - the one-window layout shows the window that has the keyboard, whichever opened last;
//! - a workspace starts in the layout the settings give its tag, and the windows are placed by
//!   it;
//! - `Super+]` and `Super+[` walk through the layouts of the settings, wrapping, and the windows
//!   are placed by each; with no master window and three columns the windows stand in columns.
//! - a layout has the shortcut the settings give it, from the start and after a change.

mod scene_support;

use scene_support::{BLUE, RED, Scene, TestResult, check, expect_fill, inner};
use trellis_comp::{KeyModifiers, KeySymbol};
use trellis_proto::{LayoutId, TrellisConfig};

fn plain_config() -> TrellisConfig {
    let mut config = TrellisConfig::default();
    config.theme.animations = false;
    config.theme.corner_radius_px = 0;
    config.rules.clear();
    config
}

fn chord(scene: &mut Scene, mods: KeyModifiers, key: KeySymbol) -> TestResult {
    let _ = scene.server()?.simulate_key(mods, key)?;
    scene.roundtrip()
}

fn layout_of(scene: &Scene) -> Result<(LayoutId, String), Box<dyn std::error::Error>> {
    let wm = scene.server()?.wm_state();
    let out = wm.outputs.first().ok_or("no output")?;
    Ok((out.layout, out.layout_symbol.clone()))
}

#[test]
fn the_one_window_layout_shows_the_window_with_the_keyboard() -> TestResult {
    let mut scene = Scene::start("layouts-monocle", plain_config())?;
    let (left, right) = scene.two_tiled()?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('m'))?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    check(!scene.pending()?, "the change of layout is still pending")?;
    check(
        layout_of(&scene)? == (LayoutId::MONOCLE, "[M]".to_owned()),
        "the state does not name the layout and its symbol",
    )?;
    let (red_at, blue_at) = (scene.geometry("left")?, scene.geometry("right")?);
    check(red_at == blue_at, "both windows have the whole area")?;
    let all = inner(red_at)?;

    // The window opened last has the keyboard and is the one that is seen.
    expect_fill(&scene.frame()?, all, BLUE, "after Super+M")?;
    // The focus moves to the first window: it comes to the top although it is first in order.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    expect_fill(&scene.frame()?, all, RED, "after the focus moved")?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('j'))?;
    expect_fill(&scene.frame()?, all, BLUE, "after the focus moved back")?;

    // And a click on it goes to the window that is seen.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('k'))?;
    let focused = scene.server()?.wm_state().focused_window_id;
    let red_id = scene
        .server()?
        .wm_state()
        .windows
        .iter()
        .find(|w| w.app_id == "left")
        .map(|w| w.id);
    check(focused == red_id, "Super+K did not focus the first window")?;
    expect_fill(&scene.frame()?, all, RED, "the first window on top again")
}

#[test]
fn a_workspace_starts_in_the_layout_of_the_settings() -> TestResult {
    let mut config = plain_config();
    config.tiling.default_layout = LayoutId::MONOCLE;
    config
        .tiling
        .tag_layouts
        .insert("2".to_owned(), LayoutId::FLOATING);
    let mut scene = Scene::start("layouts-default", config)?;
    check(
        layout_of(&scene)?.0 == LayoutId::MONOCLE,
        "tag 1 does not start in the default layout",
    )?;
    let left = scene.open("left")?;
    scene.answer(&left, RED)?;
    let right = scene.open("right")?;
    scene.answer(&right, BLUE)?;
    scene.answer(&left, RED)?;
    check(
        scene.geometry("left")? == scene.geometry("right")?,
        "the default layout did not place the windows",
    )?;

    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    check(
        layout_of(&scene)? == (LayoutId::FLOATING, "><>".to_owned()),
        "tag 2 does not start in its own layout",
    )?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(3))?;
    check(
        layout_of(&scene)?.0 == LayoutId::MONOCLE,
        "tag 3, which the settings do not name, does not start in the default layout",
    )?;
    // What the user chooses there stays when they come back.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('t'))?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(1))?;
    check(
        layout_of(&scene)?.0 == LayoutId::MONOCLE,
        "tag 1 lost its layout",
    )?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(3))?;
    check(
        layout_of(&scene)? == (LayoutId::TILE, "[]=".to_owned()),
        "tag 3 lost the layout chosen with a key",
    )
}

#[test]
fn the_layout_keys_walk_through_the_list_of_the_settings() -> TestResult {
    let mut config = plain_config();
    config.tiling.layout_cycle = ["tile", "rows", "nonesuch", "columns"]
        .into_iter()
        .map(LayoutId::parse)
        .collect::<Result<_, _>>()?;
    let mut scene = Scene::start("layouts-cycle", config)?;
    let (left, right) = scene.two_tiled()?;
    let places = |scene: &Scene| -> Result<_, Box<dyn std::error::Error>> {
        Ok((scene.geometry("left")?, scene.geometry("right")?))
    };
    let step = |scene: &mut Scene, key| -> TestResult {
        chord(scene, KeyModifiers::SUPER, key)?;
        scene.answer(&left, RED)?;
        scene.answer(&right, BLUE)
    };
    let (next, prev) = (KeySymbol::BracketRight, KeySymbol::BracketLeft);
    let (tile_left, tile_right) = places(&scene)?;
    check(
        tile_left.y == tile_right.y && tile_left.x < tile_right.x,
        "tile does not put the windows side by side",
    )?;

    step(&mut scene, next)?;
    check(layout_of(&scene)?.1 == "=-=", "Super+] did not go to rows")?;
    let (top, bottom) = places(&scene)?;
    check(
        top.x == bottom.x && top.width == bottom.width && top.y < bottom.y,
        "rows does not put one window above the other",
    )?;
    expect_fill(&scene.frame()?, inner(top)?, RED, "the upper row")?;
    expect_fill(&scene.frame()?, inner(bottom)?, BLUE, "the lower row")?;

    // The name that is no layout is passed over.
    step(&mut scene, next)?;
    check(
        layout_of(&scene)?.1 == "|||",
        "Super+] did not go to columns",
    )?;
    let (one, other) = places(&scene)?;
    check(
        one.y == other.y && one.width.abs_diff(other.width) <= 1 && one.x < other.x,
        "columns does not put the windows side by side in equal widths",
    )?;

    step(&mut scene, next)?;
    check(
        layout_of(&scene)?.0 == LayoutId::TILE && places(&scene)? == (tile_left, tile_right),
        "Super+] at the end of the list did not come back to tile",
    )?;
    step(&mut scene, prev)?;
    check(
        layout_of(&scene)?.1 == "|||",
        "Super+[ did not wrap to the end",
    )?;
    step(&mut scene, prev)?;
    check(layout_of(&scene)?.1 == "=-=", "Super+[ did not go back")?;

    // A layout from outside the list: the keys lead back into it.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('m'))?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    step(&mut scene, next)?;
    check(
        layout_of(&scene)?.0 == LayoutId::TILE,
        "Super+] from a layout outside the list did not go to its first",
    )?;

    // Another workspace has its own layout.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(2))?;
    chord(&mut scene, KeyModifiers::SUPER, prev)?;
    check(layout_of(&scene)?.1 == "|||", "tag 2 did not step")?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Digit(1))?;
    check(
        layout_of(&scene)?.0 == LayoutId::TILE,
        "tag 1 lost its layout to tag 2",
    )
}

#[test]
fn no_master_window_and_three_columns_put_the_windows_in_columns() -> TestResult {
    let mut config = plain_config();
    config.tiling.nmaster = 0;
    config.tiling.column_count = 3;
    let mut scene = Scene::start("layouts-columns", config)?;
    let (left, right) = scene.two_tiled()?;
    let (one, other) = (scene.geometry("left")?, scene.geometry("right")?);
    check(
        one.y == other.y && one.width.abs_diff(other.width) <= 1 && one.x < other.x,
        "the two windows are not equal columns",
    )?;
    // One master window for this workspace, as the AI's tool asks: the usual area is back.
    let mut server = scene.server()?;
    let core = &mut server.state_mut().core;
    let state = core.export_wm_state();
    let output = state.outputs.first().ok_or("no output")?.name.clone();
    let one = trellis_comp::TagMask::TAG_ONE;
    check(core.arrange_tags(&output, one, None, Some(1)), "no output")?;
    drop(server);
    // Any key that lays out tells the windows.
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('t'))?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    let (master, stack) = (scene.geometry("left")?, scene.geometry("right")?);
    check(
        master.width > stack.width.saturating_add(50),
        "nmaster = 1 did not bring the master area back",
    )
}

#[test]
fn a_layout_has_the_shortcut_of_the_settings_from_the_start_and_after_a_change() -> TestResult {
    let mut config = plain_config();
    let _ = config
        .keys
        .layouts
        .insert(LayoutId::parse("rows")?, "Super+Alt+R".parse()?);
    let mut scene = Scene::start("layouts-keys", config.clone())?;
    let (left, right) = scene.two_tiled()?;
    let super_alt = KeyModifiers::SUPER.with_alt();
    chord(&mut scene, super_alt, KeySymbol::Letter('r'))?;
    scene.answer(&left, RED)?;
    scene.answer(&right, BLUE)?;
    check(
        layout_of(&scene)?.1 == "=-=",
        "Super+Alt+R did not go to rows",
    )?;
    let (top, bottom) = (scene.geometry("left")?, scene.geometry("right")?);
    check(
        top.x == bottom.x && top.y < bottom.y,
        "rows does not put one window above the other",
    )?;

    config.keys.layouts.clear();
    let _ = config
        .keys
        .layouts
        .insert(LayoutId::parse("columns")?, "Super+Alt+C".parse()?);
    scene.server()?.state_mut().apply_config(config)?;
    chord(&mut scene, KeyModifiers::SUPER, KeySymbol::Letter('t'))?;
    chord(&mut scene, super_alt, KeySymbol::Letter('r'))?;
    check(
        layout_of(&scene)?.0 == LayoutId::TILE,
        "the old shortcut still works after the settings changed",
    )?;
    chord(&mut scene, super_alt, KeySymbol::Letter('c'))?;
    check(
        layout_of(&scene)?.1 == "|||",
        "the new shortcut does not work",
    )
}
