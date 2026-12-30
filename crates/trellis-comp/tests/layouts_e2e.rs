//! Tiling layouts end to end: real clients against the headless compositor.
//!
//! What must hold:
//! - the one-window layout shows the window that has the keyboard, whichever opened last;
//! - a workspace starts in the layout the settings give its tag, and the windows are placed by
//!   it.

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
