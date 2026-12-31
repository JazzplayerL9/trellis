use trellis_proto::{LayoutId, ProtoError, TrellisConfig};

use super::*;
use crate::actions::{ActionOutcome, CompositorAction};
use crate::rules::WindowKind;
use crate::tags::TagMask;
use crate::workspace::NewWindowSpec;

const OUT: &str = "eDP-1";
const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 1200,
    height: 900,
};

fn core() -> Result<CompositorCore, ProtoError> {
    let mut core = CompositorCore::new(TrellisConfig::default())?;
    core.connect_output(OUT, SCREEN);
    Ok(core)
}

const fn spec(kind: WindowKind) -> NewWindowSpec {
    NewWindowSpec {
        app_id: String::new(),
        title: String::new(),
        initial_size: (400, 300),
        kind,
        parent_terminal_id: None,
    }
}

fn tiled(core: &mut CompositorCore) -> u64 {
    core.map_window(spec(WindowKind::Normal))
}

fn dialog(core: &mut CompositorCore) -> u64 {
    core.map_window(spec(WindowKind::DialogOrModal))
}

fn geometry(core: &CompositorCore, id: u64) -> Option<Rect> {
    let wm = core.export_wm_state();
    wm.windows.iter().find(|w| w.id == id).map(|w| w.geometry)
}

fn cover(core: &CompositorCore) -> Option<u64> {
    core.export_wm_state().fullscreen_window_on(OUT)
}

fn tag(n: u8) -> TagMask {
    TagMask::from_tag(n).unwrap_or(TagMask::TAG_ONE)
}

#[test]
fn a_tiled_window_covers_and_goes_back_to_its_slot() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    let before = (geometry(&core, a), geometry(&core, b));
    assert_eq!(
        core.execute_action(CompositorAction::ToggleFullscreen),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(cover(&core), Some(b));
    assert_eq!(geometry(&core, b), Some(SCREEN));
    // The neighbour keeps its size, so nothing has to redraw behind the screen.
    assert_eq!(geometry(&core, a), before.0);
    // Its slot follows the layout meanwhile.
    core.adjust_mfact(0.1);
    core.adjust_mfact(-0.1);
    assert_eq!(geometry(&core, b), Some(SCREEN));
    core.execute_action(CompositorAction::ToggleFullscreen);
    assert_eq!(cover(&core), None);
    assert_eq!((geometry(&core, a), geometry(&core, b)), before);
    Ok(())
}

#[test]
fn a_floating_window_goes_back_to_its_rectangle() -> Result<(), ProtoError> {
    let mut core = core()?;
    let id = dialog(&mut core);
    let before = geometry(&core, id);
    assert!(core.set_fullscreen(id, true));
    assert!(
        core.set_fullscreen(id, true),
        "asking twice changes nothing"
    );
    assert_eq!(geometry(&core, id), Some(SCREEN));
    assert_eq!(core.window_placement(id).map(|p| p.geometry), before);
    // A change of its floating rectangle is kept for later.
    let moved = Rect {
        x: 50,
        y: 60,
        width: 300,
        height: 200,
    };
    core.set_floating_geometry(id, moved);
    assert_eq!(geometry(&core, id), Some(SCREEN));
    assert!(!core.set_fullscreen(id, false));
    assert_eq!(geometry(&core, id), Some(moved));
    Ok(())
}

#[test]
fn a_shrunken_output_keeps_the_restored_window_reachable() -> Result<(), ProtoError> {
    let mut core = core()?;
    let id = dialog(&mut core);
    core.set_floating_geometry(
        id,
        Rect {
            x: 1000,
            y: 800,
            width: 300,
            height: 200,
        },
    );
    core.set_fullscreen(id, true);
    let small = Rect {
        width: 640,
        height: 480,
        ..SCREEN
    };
    core.connect_output(OUT, small);
    assert_eq!(geometry(&core, id), Some(small));
    core.set_fullscreen(id, false);
    let back = geometry(&core, id).unwrap_or_default();
    assert_eq!((back.x, back.y), (640 - 32, 480 - 32));
    Ok(())
}

#[test]
fn a_background_window_cannot_cover_the_screen() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    assert!(!core.set_fullscreen(a, true));
    assert_eq!(cover(&core), None);
    // On a hidden tag it may ask, and covers once the user goes there.
    core.view_tags(tag(2));
    assert!(core.set_fullscreen(b, true));
    assert_eq!(cover(&core), None);
    core.view_tags(TagMask::TAG_ONE);
    assert_eq!(cover(&core), Some(b));
    assert!(!core.set_fullscreen(999, true));
    // Nor slip in under a floating window that has the focus.
    core.set_fullscreen(b, false);
    dialog(&mut core);
    assert!(!core.set_fullscreen(b, true));
    assert_eq!(cover(&core), None);
    Ok(())
}

#[test]
fn a_hidden_request_does_not_cover_the_window_focused_there() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    core.view_tags(tag(2));
    assert!(core.set_fullscreen(a, true));
    core.view_tags(TagMask::TAG_ONE);
    assert_eq!(core.focused_window_id(), Some(b));
    assert_eq!(cover(&core), None);
    assert!(!core.is_fullscreen(a));
    Ok(())
}

#[test]
fn focus_on_a_tiled_window_ends_fullscreen() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    let slot = geometry(&core, b);
    core.set_fullscreen(b, true);
    core.cycle_focus(true);
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(cover(&core), None);
    assert_eq!(geometry(&core, b), slot);
    // The same for a new window.
    core.set_fullscreen(a, true);
    let c = tiled(&mut core);
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(cover(&core), None);
    // One that opens without the focus stays below.
    core.set_fullscreen(c, true);
    core.map_window_with_focus(spec(WindowKind::Normal), false);
    assert_eq!(cover(&core), Some(c));
    Ok(())
}

#[test]
fn a_focused_floating_window_rises_and_stays_above() -> Result<(), ProtoError> {
    let mut core = core()?;
    let old = dialog(&mut core);
    let video = tiled(&mut core);
    core.set_fullscreen(video, true);
    assert!(!core.is_above_fullscreen(old));
    let note = dialog(&mut core);
    assert_eq!(cover(&core), Some(video));
    assert!(core.is_above_fullscreen(note) && !core.is_above_fullscreen(old));
    core.focus_window(Some(video));
    assert!(core.is_above_fullscreen(note), "the note was buried");
    core.unmap_window(note);
    assert_eq!(core.focused_window_id(), Some(video));
    assert_eq!(cover(&core), Some(video));
    // Fullscreen started anew covers every window.
    let second = dialog(&mut core);
    core.focus_window(Some(video));
    core.set_fullscreen(video, false);
    core.set_fullscreen(video, true);
    assert!(!core.is_above_fullscreen(second));
    Ok(())
}

#[test]
fn fullscreen_on_another_tag_buries_nothing_here() -> Result<(), ProtoError> {
    let mut core = core()?;
    assert!(!core.any_fullscreen());
    let video = tiled(&mut core);
    assert!(!core.any_fullscreen());
    core.set_fullscreen(video, true);
    let note = dialog(&mut core);
    assert!(core.is_above_fullscreen(note));
    // Without the focus, so that coming back does not raise the note again.
    core.focus_window(Some(video));
    core.view_tags(tag(2));
    assert!(core.any_fullscreen(), "it still is, on its own tag");
    let game = tiled(&mut core);
    assert!(core.set_fullscreen(game, true));
    core.view_tags(TagMask::TAG_ONE);
    assert_eq!(cover(&core), Some(video));
    assert!(core.is_above_fullscreen(note), "the note was buried");
    core.set_fullscreen(video, false);
    core.set_fullscreen(game, false);
    assert!(!core.any_fullscreen());
    Ok(())
}

#[test]
fn only_one_shown_window_covers() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = tiled(&mut core);
    core.set_fullscreen(a, true);
    core.view_tags(tag(2));
    let b = tiled(&mut core);
    core.set_fullscreen(b, true);
    assert!(core.is_fullscreen(a) && core.is_fullscreen(b));
    core.toggle_view_tags(TagMask::TAG_ONE);
    assert_eq!(cover(&core), Some(b));
    assert!(!core.is_fullscreen(a));
    Ok(())
}

#[test]
fn tags_and_sending_keep_fullscreen_and_closing_ends_it() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    core.set_fullscreen(b, true);
    core.view_tags(tag(3));
    assert_eq!(cover(&core), None);
    core.view_tags(TagMask::TAG_ONE);
    assert_eq!(cover(&core), Some(b));
    core.send_focused_to_tags(tag(4));
    assert_eq!(cover(&core), None);
    assert_eq!(core.focused_window_id(), Some(a));
    core.view_tags(tag(4));
    assert_eq!(cover(&core), Some(b));
    core.unmap_window(b);
    assert_eq!(cover(&core), None);
    core.view_tags(TagMask::TAG_ONE);
    assert_ne!(geometry(&core, a), Some(SCREEN));
    Ok(())
}

#[test]
fn every_layout_covers_and_the_place_in_the_tiling_is_kept() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (_, b, _) = (tiled(&mut core), tiled(&mut core), tiled(&mut core));
    core.focus_window(Some(b));
    for layout in [LayoutId::TILE, LayoutId::MONOCLE, LayoutId::FLOATING] {
        core.set_layout(layout);
        assert!(core.set_fullscreen(b, true));
        assert_eq!(geometry(&core, b), Some(SCREEN), "{layout:?}");
        assert_eq!(
            core.window_placement(b).and_then(|p| p.position),
            Some((2, 3))
        );
        core.set_fullscreen(b, false);
        assert_ne!(geometry(&core, b), Some(SCREEN), "{layout:?}");
    }
    Ok(())
}

#[test]
fn the_shortcut_without_a_window_does_nothing() -> Result<(), ProtoError> {
    assert_eq!(
        core()?.execute_action(CompositorAction::ToggleFullscreen),
        ActionOutcome::NoOp
    );
    Ok(())
}

#[test]
fn a_window_ends_fullscreen_when_it_draws_and_not_before() -> Result<(), ProtoError> {
    let mut core = core()?;
    let _ = tiled(&mut core);
    let film = tiled(&mut core);
    assert!(core.set_fullscreen(film, true));
    let unseen =
        |core: &mut CompositorCore| core.map_window_that(spec(WindowKind::Normal), true, false);

    // One that goes without having drawn leaves everything as it was.
    let clip = unseen(&mut core);
    assert_eq!(
        core.focused_window_id(),
        Some(clip),
        "it wants the keyboard"
    );
    assert_eq!(cover(&core), Some(film));
    core.unmap_window(clip);
    assert_eq!(
        (cover(&core), core.focused_window_id()),
        (Some(film), Some(film))
    );

    let app = unseen(&mut core);
    assert_eq!(cover(&core), Some(film));
    assert!(core.window_drew(app));
    assert_eq!(cover(&core), None);
    assert!(!core.window_drew(app), "only once");

    // The key makes the one with the keyboard fullscreen, and only that one.
    core.focus_window(Some(film));
    assert!(core.set_fullscreen(film, true));
    let hasty = unseen(&mut core);
    assert!(core.set_fullscreen(hasty, true));
    assert!(!core.is_fullscreen(film));
    assert_eq!(cover(&core), Some(hasty));
    Ok(())
}
