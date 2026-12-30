use trellis_proto::config::{NewWindowPlacement, WindowRuleConfig};
use trellis_proto::{ProtoError, Rect, TrellisConfig};

use super::*;
use crate::actions::{CompositorAction, KeyModifiers, KeySymbol, resolve_keybind};
use crate::rules::WindowKind;
use crate::workspace::NewWindowSpec;

const A: &str = "A-1";
const B: &str = "B-1";
const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 1200,
    height: 900,
};
/// A second screen to the right of [`SCREEN`].
const BESIDE: Rect = Rect {
    x: 1200,
    y: 0,
    width: 1600,
    height: 900,
};

use Direction::{Down, Left, Right, Up};

fn core_with(config: TrellisConfig) -> Result<CompositorCore, ProtoError> {
    let mut core = CompositorCore::new(config)?;
    core.connect_output(A, SCREEN);
    Ok(core)
}

fn core() -> Result<CompositorCore, ProtoError> {
    core_with(TrellisConfig::default())
}

fn two_outputs() -> Result<CompositorCore, ProtoError> {
    let mut core = core()?;
    core.connect_output(B, BESIDE);
    Ok(core)
}

fn spec(app_id: &str) -> NewWindowSpec {
    NewWindowSpec {
        app_id: app_id.to_owned(),
        title: String::new(),
        initial_size: (400, 300),
        kind: WindowKind::Normal,
        parent_terminal_id: None,
    }
}

fn open(core: &mut CompositorCore) -> u64 {
    core.map_window(spec("app"))
}

/// Three tiles on [`A`]: a master on the left, two stacked on the right; the last has the focus.
fn three_tiles(core: &mut CompositorCore) -> (u64, u64, u64) {
    (open(core), open(core), open(core))
}

fn at(core: &CompositorCore, id: u64) -> Option<Rect> {
    core.windows.get(&id).map(|win| win.geometry)
}

fn output_of(core: &CompositorCore, id: u64) -> Option<&str> {
    core.windows.get(&id).map(|win| win.output.as_str())
}

/// The tiling order of the windows that are listed.
fn order(core: &CompositorCore) -> Vec<u64> {
    core.export_wm_state()
        .windows
        .iter()
        .map(|w| w.id)
        .collect()
}

/// Presses a chord as the keyboard would.
fn press(core: &mut CompositorCore, mods: KeyModifiers, key: KeySymbol) -> Option<ActionOutcome> {
    resolve_keybind(mods, key).map(|action| core.execute_action(action))
}

/// One window at a time, by its key, so that no test here names a layout.
fn one_at_a_time(core: &mut CompositorCore) {
    let _ = press(core, KeyModifiers::SUPER, KeySymbol::Letter('m'));
}

fn floating_layout(core: &mut CompositorCore) {
    let _ = press(core, KeyModifiers::SUPER, KeySymbol::Letter('f'));
}

fn float_at(core: &mut CompositorCore, id: u64, place: Rect) -> Option<Rect> {
    core.focus_window(Some(id));
    assert!(core.toggle_floating());
    core.set_floating_geometry(id, place)
}

const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn arrows_go_to_the_tile_on_that_side_and_prefer_the_one_used_last() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (master, top, bottom) = three_tiles(&mut core);
    assert_eq!(core.focused_window_id(), Some(bottom));
    assert!(core.focus_in_direction(Up));
    assert_eq!(core.focused_window_id(), Some(top));
    assert!(core.focus_in_direction(Down));
    assert_eq!(core.focused_window_id(), Some(bottom));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(master));
    // Both stack tiles share the master's edge: the one used last.
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), Some(bottom));
    core.focus_window(Some(top));
    assert!(core.focus_in_direction(Left));
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), Some(top));
    Ok(())
}

#[test]
fn at_the_edge_of_the_only_screen_an_arrow_does_nothing() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (master, top, bottom) = three_tiles(&mut core);
    for (from, dirs) in [
        (master, [Left, Up, Down].as_slice()),
        (top, [Up, Right].as_slice()),
        (bottom, [Down, Right].as_slice()),
    ] {
        for &dir in dirs {
            core.focus_window(Some(from));
            let history = core.focus_history.clone();
            assert!(!core.focus_in_direction(dir), "{dir:?} of {from}");
            assert_eq!(core.focused_window_id(), Some(from));
            assert_eq!(core.focus_history, history);
            assert_eq!(
                core.execute_window_action(WindowAction::Focus(dir)),
                ActionOutcome::NoOp
            );
        }
    }
    // Without windows, and without outputs.
    let mut empty = self::core()?;
    assert!(!empty.focus_in_direction(Left));
    let mut nothing = CompositorCore::new(TrellisConfig::default())?;
    for dir in Direction::ALL {
        assert!(!nothing.focus_in_direction(dir));
        assert!(!nothing.swap_in_direction(dir));
    }
    Ok(())
}

#[test]
fn the_gap_between_tiles_may_be_as_wide_as_the_settings_allow() -> Result<(), ProtoError> {
    for gap in [0, 1, 8, 128] {
        let mut config = TrellisConfig::default();
        config.tiling.inner_gap_px = gap;
        config.tiling.outer_gap_px = gap;
        let mut core = core_with(config)?;
        let (master, top, bottom) = three_tiles(&mut core);
        assert!(core.focus_in_direction(Up), "gap {gap}");
        assert_eq!(core.focused_window_id(), Some(top), "gap {gap}");
        assert!(core.focus_in_direction(Left), "gap {gap}");
        assert_eq!(core.focused_window_id(), Some(master), "gap {gap}");
        assert!(core.focus_in_direction(Right), "gap {gap}");
        assert!(core.focus_in_direction(Down), "gap {gap}");
        assert_eq!(core.focused_window_id(), Some(bottom), "gap {gap}");
    }
    Ok(())
}

#[test]
fn a_fullscreen_window_is_left_as_from_its_place_and_stops_covering() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (master, _top, bottom) = three_tiles(&mut core);
    assert!(core.toggle_fullscreen());
    assert_eq!(at(&core, bottom), Some(SCREEN));
    // Its slot is at the bottom right: nothing below it, the master to the left.
    assert!(!core.focus_in_direction(Down));
    assert!(core.is_fullscreen(bottom));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(master));
    assert!(!core.is_fullscreen(bottom));
    Ok(())
}

#[test]
fn one_window_at_a_time_is_walked_in_order_and_around() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (first, second, third) = three_tiles(&mut core);
    one_at_a_time(&mut core);
    assert_eq!(at(&core, first), at(&core, third));
    for (dir, want) in [
        (Left, second),
        (Up, first),
        // Around the start and the end.
        (Left, third),
        (Right, first),
        (Down, second),
        (Right, third),
        (Down, first),
    ] {
        assert!(core.focus_in_direction(dir), "{dir:?}");
        assert_eq!(core.focused_window_id(), Some(want), "{dir:?}");
    }
    // A single window has nowhere to go.
    let mut alone = self::core()?;
    let only = open(&mut alone);
    one_at_a_time(&mut alone);
    assert!(!alone.focus_in_direction(Right));
    assert_eq!(alone.focused_window_id(), Some(only));
    Ok(())
}

#[test]
fn at_the_end_of_a_stack_the_next_output_comes_before_going_around() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let (first, _second, third) = three_tiles(&mut core);
    one_at_a_time(&mut core);
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), None);
    assert_eq!(core.export_wm_state().focused_output.as_deref(), Some(B));
    // Back: the window that was left.
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(third));
    // No output to the left of A: around to... the previous one first, then the start wraps.
    core.focus_window(Some(first));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(third));
    Ok(())
}

#[test]
fn floating_windows_are_reached_after_tiles_and_go_by_their_middles() -> Result<(), ProtoError> {
    let mut core = core()?;
    let tile = open(&mut core);
    let note = open(&mut core);
    let other = open(&mut core);
    assert!(float_at(&mut core, note, rect(700, 300, 200, 100)).is_some());
    assert!(float_at(&mut core, other, rect(100, 300, 200, 100)).is_some());
    // From the only tile: no tile anywhere, the floating ones by side.
    core.focus_window(Some(tile));
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), Some(note));
    // The key raises what it chooses.
    assert!(core.stack_position(note) > core.stack_position(other));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(other));
    assert!(core.stack_position(other) > core.stack_position(note));
    // Left of the left one there is only the tile's middle to the right: nothing.
    assert!(!core.focus_in_direction(Left));
    // No floating window above: the tile, if its middle is above.
    let tile_middle = at(&core, tile).map(|r| r.y + i32::try_from(r.height / 2).unwrap_or(0));
    assert!(
        tile_middle > Some(350),
        "the test expects the tile's middle below the notes'"
    );
    assert!(core.focus_in_direction(Down));
    assert_eq!(core.focused_window_id(), Some(tile));
    Ok(())
}

#[test]
fn in_the_floating_layout_every_window_goes_by_its_middle() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (master, top, bottom) = three_tiles(&mut core);
    floating_layout(&mut core);
    // They stay where the tiling had them.
    assert!(core.floats(master) && core.floats(top));
    assert!(core.focus_in_direction(Up));
    assert_eq!(core.focused_window_id(), Some(top));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(master));
    assert!(core.focus_in_direction(Right));
    // No places to swap in this layout, and no tile to promote.
    let before = (at(&core, master), at(&core, top), at(&core, bottom));
    assert!(!core.swap_in_direction(Left));
    assert!(!core.swap_with_neighbour(true));
    assert!(!core.promote_focused());
    assert_eq!(
        (at(&core, master), at(&core, top), at(&core, bottom)),
        before
    );
    Ok(())
}

#[test]
fn over_the_edge_the_focus_goes_to_the_window_last_used_on_the_next_output()
-> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let (master, top, bottom) = three_tiles(&mut core);
    // B is empty: it gets the focus itself, and the next window opens there.
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), None);
    let far_first = open(&mut core);
    let far = open(&mut core);
    assert_eq!(output_of(&core, far), Some(B));
    assert_eq!(output_of(&core, far_first), Some(B));
    // From B's master to the left: A, the window used last there.
    core.focus_window(Some(far_first));
    assert!(core.focus_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(bottom));
    // Inside A first, then over the edge, to the window used last on B.
    core.focus_window(Some(master));
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), Some(bottom));
    assert!(core.focus_in_direction(Right));
    assert_eq!(core.focused_window_id(), Some(far_first));
    // Up and down there is no output.
    core.focus_window(Some(top));
    assert!(!core.focus_in_direction(Up));
    let _ = far;
    Ok(())
}

#[test]
fn with_nothing_focused_any_arrow_takes_the_window_last_used_there() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (_master, top, _bottom) = three_tiles(&mut core);
    core.focus_window(Some(top));
    core.focus_window(None);
    assert!(core.focus_in_direction(Down));
    assert_eq!(core.focused_window_id(), Some(top));
    Ok(())
}

#[test]
fn shift_arrows_swap_the_tile_with_its_neighbour_and_keep_the_focus() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (master, top, bottom) = three_tiles(&mut core);
    let before = (at(&core, master), at(&core, top), at(&core, bottom));
    assert!(core.swap_in_direction(Left));
    assert_eq!(core.focused_window_id(), Some(bottom));
    assert_eq!(
        (at(&core, bottom), at(&core, top), at(&core, master)),
        before
    );
    // Now on the left: nothing further left, up or down.
    for dir in [Left, Up, Down] {
        assert!(!core.swap_in_direction(dir), "{dir:?}");
    }
    assert_eq!(order(&core), [bottom, top, master]);
    // Back to the right: with the stack tile used last.
    core.focus_window(Some(master));
    core.focus_window(Some(bottom));
    assert!(core.swap_in_direction(Right));
    assert_eq!(
        (at(&core, master), at(&core, top), at(&core, bottom)),
        before
    );
    assert!(core.swap_in_direction(Up));
    assert_eq!(order(&core), [master, bottom, top]);
    assert_eq!(
        core.execute_window_action(WindowAction::Swap(Up)),
        ActionOutcome::NoOp
    );
    assert_eq!(
        core.execute_window_action(WindowAction::Swap(Down)),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(order(&core), [master, top, bottom]);
    Ok(())
}

#[test]
fn a_swap_over_the_edge_sends_the_window_to_the_output_there() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let (master, top, bottom) = three_tiles(&mut core);
    assert!(core.swap_in_direction(Right));
    assert_eq!(output_of(&core, bottom), Some(B));
    assert_eq!(core.focused_window_id(), Some(bottom));
    assert_eq!(core.export_wm_state().focused_output.as_deref(), Some(B));
    // The two left behind share A again; the one sent has B to itself.
    assert_eq!(
        at(&core, top).map(|r| r.height),
        at(&core, master).map(|r| r.height)
    );
    assert!(at(&core, bottom).is_some_and(|r| r.x >= BESIDE.x));
    // And back; no output above or below.
    assert!(!core.swap_in_direction(Up));
    assert!(core.swap_in_direction(Left));
    assert_eq!(output_of(&core, bottom), Some(A));
    // A floating window has no place to swap, but it goes to the output too.
    assert!(float_at(&mut core, top, rect(300, 200, 200, 100)).is_some());
    assert!(!core.swap_in_direction(Left));
    assert!(core.swap_in_direction(Right));
    assert_eq!(output_of(&core, top), Some(B));
    assert_eq!(at(&core, top), Some(rect(1500, 200, 200, 100)));
    Ok(())
}

#[test]
fn one_window_at_a_time_has_no_places_to_swap() -> Result<(), ProtoError> {
    let mut core = core()?;
    let _ = three_tiles(&mut core);
    one_at_a_time(&mut core);
    let before = order(&core);
    for dir in Direction::ALL {
        assert!(!core.swap_in_direction(dir));
    }
    assert!(!core.swap_with_neighbour(true));
    assert_eq!(order(&core), before);
    Ok(())
}

#[test]
fn swapping_with_the_next_and_previous_goes_around_the_ends() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    assert!(core.swap_with_neighbour(true));
    assert_eq!(order(&core), [c, b, a]);
    assert!(core.swap_with_neighbour(true));
    assert_eq!(order(&core), [b, c, a]);
    assert!(core.swap_with_neighbour(false));
    assert_eq!(order(&core), [c, b, a]);
    assert!(core.swap_with_neighbour(false));
    assert_eq!(order(&core), [a, b, c]);
    assert_eq!(core.focused_window_id(), Some(c));
    // Through the actions, and with nothing to swap with.
    assert_eq!(
        core.execute_window_action(WindowAction::SwapPrev),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(order(&core), [a, c, b]);
    assert_eq!(
        core.execute_window_action(WindowAction::SwapNext),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(order(&core), [a, b, c]);
    let mut alone = self::core()?;
    let _ = open(&mut alone);
    assert!(!alone.swap_with_neighbour(true));
    assert!(!alone.swap_with_neighbour(false));
    alone.focus_window(None);
    assert!(!alone.swap_with_neighbour(true));
    Ok(())
}

#[test]
fn a_floating_window_is_no_neighbour_to_swap_with() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    assert!(float_at(&mut core, b, rect(300, 200, 200, 100)).is_some());
    assert!(!core.swap_with_neighbour(true));
    core.focus_window(Some(c));
    assert!(core.swap_with_neighbour(true));
    assert_eq!(order(&core), [c, b, a]);
    Ok(())
}

#[test]
fn the_master_key_brings_the_window_to_the_front_and_the_second_on_the_master()
-> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    let master_place = at(&core, a);
    assert!(core.promote_focused());
    // The others keep their order behind it.
    assert_eq!(order(&core), [c, a, b]);
    assert_eq!(at(&core, c), master_place);
    assert_eq!(core.focused_window_id(), Some(c));
    // On the master: the second comes up and has the focus; again goes back.
    assert!(core.promote_focused());
    assert_eq!(order(&core), [a, c, b]);
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(at(&core, a), master_place);
    assert_eq!(
        core.execute_window_action(WindowAction::Promote),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(order(&core), [c, a, b]);
    // A floating window is no tile; a single tile stays.
    assert!(float_at(&mut core, b, rect(300, 200, 200, 100)).is_some());
    assert!(!core.promote_focused());
    core.unmap_window(a);
    core.focus_window(Some(c));
    assert!(!core.promote_focused());
    assert_eq!(
        core.execute_window_action(WindowAction::Promote),
        ActionOutcome::NoOp
    );
    Ok(())
}

#[test]
fn the_master_is_the_first_tile_shown_not_the_first_window_there_is() -> Result<(), ProtoError> {
    let mut core = core()?;
    let hidden = open(&mut core);
    core.send_focused_to_tags(TagMask::from_raw(0b10));
    let (a, b, c) = three_tiles(&mut core);
    assert!(core.promote_focused());
    assert_eq!(core.window_order, [hidden, c, a, b]);
    Ok(())
}

#[test]
fn a_window_sent_to_the_next_output_takes_its_tags_and_the_focus_along() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    assert!(core.view_tags_on(B, TagMask::from_raw(0b100)));
    assert!(core.view_tags_on(A, TagMask::TAG_ONE));
    let (a, b, c) = three_tiles(&mut core);
    assert!(core.send_focused_to_next_output());
    assert_eq!(output_of(&core, c), Some(B));
    assert_eq!(core.window_placement(c).map(|p| p.tags.bits()), Some(0b100));
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(core.export_wm_state().focused_output.as_deref(), Some(B));
    assert!(core.is_on_display(c));
    assert!(at(&core, c).is_some_and(|r| r.x >= BESIDE.x));
    // Around the last output, back to the first.
    assert_eq!(
        core.execute_window_action(WindowAction::SendToNextOutput),
        ActionOutcome::RelayoutRequired
    );
    assert_eq!(output_of(&core, c), Some(A));
    assert_eq!(core.window_placement(c).map(|p| p.tags.bits()), Some(1));
    // That output is its home now: it comes back to it after the output was away.
    assert!(core.send_focused_to_next_output());
    core.disconnect_output(B);
    assert_eq!(output_of(&core, c), Some(A));
    core.connect_output(B, BESIDE);
    assert_eq!(output_of(&core, c), Some(B));
    assert_eq!(
        (output_of(&core, a), output_of(&core, b)),
        (Some(A), Some(A))
    );
    Ok(())
}

#[test]
fn sending_needs_another_output_and_a_window_on_screen() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    assert!(!core.send_focused_to_next_output());
    assert_eq!(
        core.execute_window_action(WindowAction::SendToNextOutput),
        ActionOutcome::NoOp
    );
    core.connect_output(B, BESIDE);
    assert!(!core.send_window_to_output(a, A));
    assert!(!core.send_window_to_output(a, "nowhere"));
    assert!(!core.send_window_to_output(99, B));
    // On a tag that is not shown: its place is not the screen's to move.
    core.send_focused_to_tags(TagMask::from_raw(0b10));
    assert!(!core.send_window_to_output(a, B));
    assert_eq!(output_of(&core, a), Some(A));
    core.focus_window(None);
    assert!(!core.send_focused_to_next_output());
    Ok(())
}

#[test]
fn a_floating_window_keeps_its_place_on_the_other_output_and_stays_in_reach()
-> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let a = open(&mut core);
    assert!(float_at(&mut core, a, rect(1000, 700, 300, 150)).is_some());
    assert!(core.send_focused_to_next_output());
    assert_eq!(at(&core, a), Some(rect(2200, 700, 300, 150)));
    assert_eq!(core.floating_place(a), Some(rect(2200, 700, 300, 150)));
    // Back onto the smaller output: the same corner distance, still on it.
    assert!(core.send_focused_to_next_output());
    assert_eq!(at(&core, a), Some(rect(1000, 700, 300, 150)));
    // A window without the focus keeps none.
    let b = open(&mut core);
    assert!(core.send_window_to_output(a, B));
    assert_eq!(core.focused_window_id(), Some(b));
    assert_eq!(output_of(&core, a), Some(B));
    Ok(())
}

#[test]
fn a_fullscreen_window_covers_the_output_it_is_sent_to() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let (_a, _b, c) = three_tiles(&mut core);
    assert!(core.toggle_fullscreen());
    assert!(core.send_focused_to_next_output());
    assert!(core.is_fullscreen(c));
    assert_eq!(at(&core, c), Some(BESIDE));
    Ok(())
}

#[test]
fn a_swallowed_terminal_goes_along_to_the_other_output() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let terminal = open(&mut core);
    let viewer = core.map_window(NewWindowSpec {
        parent_terminal_id: Some(terminal),
        ..spec("viewer")
    });
    assert!(core.send_focused_to_next_output());
    core.unmap_window(viewer);
    assert_eq!(output_of(&core, terminal), Some(B));
    assert_eq!(core.focused_window_id(), Some(terminal));
    assert!(core.is_on_display(terminal));
    Ok(())
}

/// Taps `Super+Tab` (or with `backward`, `Super+Shift+Tab`) through the key table.
fn tap(core: &mut CompositorCore, backward: bool) -> Option<ActionOutcome> {
    let mods = if backward {
        KeyModifiers::SUPER_SHIFT
    } else {
        KeyModifiers::SUPER
    };
    press(core, mods, KeySymbol::Tab)
}

#[test]
fn a_tap_and_release_goes_to_the_window_before_and_the_next_one_back() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    core.focus_window(Some(b));
    core.focus_window(Some(c));
    for want in [b, c, b, c] {
        assert_eq!(tap(&mut core, false), Some(ActionOutcome::RelayoutRequired));
        assert!(core.is_switching_windows());
        assert!(!core.end_window_switch(true));
        assert!(!core.is_switching_windows());
        assert_eq!(core.focused_window_id(), Some(want));
    }
    // The third window was never passed.
    assert_eq!(core.focus_history, [a, b, c]);
    Ok(())
}

#[test]
fn held_taps_go_on_through_the_windows_and_only_the_last_counts_as_used() -> Result<(), ProtoError>
{
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    let d = open(&mut core);
    assert_eq!(core.focus_history, [a, b, c, d]);
    for want in [c, b, a, d, c, b] {
        assert_eq!(tap(&mut core, false), Some(ActionOutcome::RelayoutRequired));
        assert_eq!(core.focused_window_id(), Some(want));
    }
    assert_eq!(
        core.window_switch_list(),
        Some(([d, c, b, a].as_slice(), Some(b)))
    );
    assert!(!core.end_window_switch(true));
    assert_eq!(core.window_switch_list(), None);
    // As before, with the window stopped on as the most recent.
    assert_eq!(core.focus_history, [a, c, d, b]);
    // So a tap now goes to the window it all started on.
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(d));
    assert!(!core.end_window_switch(true));
    assert_eq!(core.focus_history, [a, c, b, d]);
    Ok(())
}

#[test]
fn with_shift_the_taps_go_the_other_way_and_shift_may_come_and_go() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    assert_eq!(tap(&mut core, true), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(tap(&mut core, true), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(core.focused_window_id(), Some(b));
    // Shift let go: on in the first direction, in the same list.
    assert_eq!(tap(&mut core, false), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(tap(&mut core, false), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(core.focused_window_id(), Some(c));
    assert!(!core.end_window_switch(true));
    assert_eq!(core.focus_history, [a, b, c]);
    Ok(())
}

#[test]
fn giving_up_goes_back_to_the_first_window_and_leaves_the_history_as_it_was()
-> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    assert!(core.switch_window(false));
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(a));
    assert!(core.end_window_switch(false));
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(core.focus_history, [a, b, c]);
    // Given up where it started: nothing moves. And with no cycle: nothing at all.
    assert!(core.switch_window(false));
    assert!(core.switch_window(true));
    assert!(!core.end_window_switch(false));
    assert_eq!(core.focus_history, [a, b, c]);
    assert!(!core.end_window_switch(false));
    assert!(!core.end_window_switch(true));
    Ok(())
}

#[test]
fn a_window_that_closes_meanwhile_is_passed_also_the_first_one() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    let d = open(&mut core);
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(c));
    core.unmap_window(b);
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(a));
    // The window it started on is gone: giving up stays here.
    core.unmap_window(d);
    assert!(!core.end_window_switch(false));
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(core.focus_history, [c, a]);
    Ok(())
}

#[test]
fn only_windows_on_screen_take_part_on_every_output() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let hidden = open(&mut core);
    core.send_focused_to_tags(TagMask::from_raw(0b10));
    let a = open(&mut core);
    assert!(core.focus_in_direction(Right));
    let far = open(&mut core);
    assert_eq!(output_of(&core, far), Some(B));
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(
        core.window_switch_list(),
        Some(([far, a].as_slice(), Some(a)))
    );
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(far));
    assert!(!core.end_window_switch(true));
    assert!(!core.is_on_display(hidden));
    // What each output remembers for its tags is the window stopped on, not one passed.
    let remembered = |core: &CompositorCore, output: &str| {
        core.outputs
            .get(output)
            .and_then(|out| out.last_focused_by_tag.get(&1).copied())
    };
    assert_eq!(
        (remembered(&core, A), remembered(&core, B)),
        (Some(a), Some(far))
    );
    Ok(())
}

#[test]
fn a_window_never_used_still_takes_part_after_the_used_ones() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    let quiet = core.map_window_with_focus(spec("quiet"), false);
    let b = open(&mut core);
    assert_eq!(core.focus_history, [a, b]);
    assert!(core.switch_window(false));
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(quiet));
    assert!(!core.end_window_switch(true));
    assert_eq!(core.focus_history, [a, b, quiet]);
    Ok(())
}

#[test]
fn alone_or_with_nothing_a_tap_changes_nothing() -> Result<(), ProtoError> {
    let mut core = core()?;
    assert_eq!(tap(&mut core, false), Some(ActionOutcome::NoOp));
    assert!(core.is_switching_windows());
    assert!(!core.end_window_switch(true));
    let only = open(&mut core);
    assert_eq!(tap(&mut core, false), Some(ActionOutcome::NoOp));
    assert_eq!(tap(&mut core, true), Some(ActionOutcome::NoOp));
    assert_eq!(core.focused_window_id(), Some(only));
    assert!(!core.end_window_switch(false));
    // Nothing focused: the tap takes the window used last.
    core.focus_window(None);
    assert_eq!(tap(&mut core, false), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(core.focused_window_id(), Some(only));
    Ok(())
}

#[test]
fn any_other_action_ends_the_cycle_where_it_is() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    assert!(core.switch_window(false));
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(a));
    let _ = core.execute_action(CompositorAction::SpawnTerminal);
    assert!(!core.is_switching_windows());
    assert_eq!(core.focus_history, [b, c, a]);
    // A window key too, before it does its own work.
    assert!(core.switch_window(false));
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(
        core.execute_action(CompositorAction::Window(WindowAction::Focus(Left))),
        ActionOutcome::RelayoutRequired
    );
    assert!(!core.is_switching_windows());
    assert_eq!(core.focus_history, [b, c, a]);
    Ok(())
}

#[test]
fn the_tags_viewed_before_come_back_and_then_the_others_again() -> Result<(), ProtoError> {
    let mut core = core()?;
    let key = |core: &mut CompositorCore| press(core, KeyModifiers::SUPER_CTRL, KeySymbol::Tab);
    // Never viewed anything else.
    assert_eq!(key(&mut core), Some(ActionOutcome::NoOp));
    let view = |core: &CompositorCore| core.output_view(None).map(|(_, tags)| tags.bits());
    core.view_tags(TagMask::from_raw(0b100));
    core.view_tags(TagMask::from_raw(0b1000));
    assert_eq!(key(&mut core), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(view(&core), Some(0b100));
    assert_eq!(key(&mut core), Some(ActionOutcome::RelayoutRequired));
    assert_eq!(view(&core), Some(0b1000));
    // Viewing the same tags again is no change.
    core.view_tags(TagMask::from_raw(0b1000));
    assert!(core.view_last_tags());
    assert_eq!(view(&core), Some(0b100));
    // A tag added to the view counts as a view of its own.
    core.toggle_view_tags(TagMask::TAG_ONE);
    assert_eq!(view(&core), Some(0b101));
    assert!(core.view_last_tags());
    assert_eq!(view(&core), Some(0b100));
    assert!(core.view_last_tags());
    assert_eq!(view(&core), Some(0b101));
    Ok(())
}

#[test]
fn every_output_has_its_own_tags_from_before() -> Result<(), ProtoError> {
    let mut core = two_outputs()?;
    let view = |core: &CompositorCore, output: &str| {
        core.output_view(Some(output)).map(|(_, tags)| tags.bits())
    };
    assert!(core.view_tags_on(A, TagMask::from_raw(0b10)));
    assert!(core.view_tags_on(B, TagMask::from_raw(0b1000)));
    assert!(core.view_tags_on(B, TagMask::from_raw(0b100)));
    assert!(core.view_last_tags());
    assert_eq!((view(&core, A), view(&core, B)), (Some(0b10), Some(0b1000)));
    assert!(core.view_tags_on(A, TagMask::from_raw(0b10)));
    assert!(core.view_last_tags());
    assert_eq!((view(&core, A), view(&core, B)), (Some(1), Some(0b1000)));
    // An output that went away is forgotten; nothing is left to go back to on a new one.
    core.disconnect_output(B);
    core.view_tags(TagMask::from_raw(0b10));
    core.connect_output(B, BESIDE);
    core.focused_output = Some(B.to_owned());
    assert!(!core.view_last_tags());
    Ok(())
}

#[test]
fn the_urgent_key_goes_to_the_window_that_asks_wherever_it_is() -> Result<(), ProtoError> {
    let mut core = core()?;
    assert!(!core.focus_urgent());
    let (a, b, c) = three_tiles(&mut core);
    core.set_urgent(a, true);
    assert_eq!(
        press(&mut core, KeyModifiers::SUPER, KeySymbol::Letter('u')),
        Some(ActionOutcome::RelayoutRequired)
    );
    assert_eq!(core.focused_window_id(), Some(a));
    // It no longer asks.
    assert_eq!(
        press(&mut core, KeyModifiers::SUPER, KeySymbol::Letter('U')),
        Some(ActionOutcome::NoOp)
    );
    // On a tag that is not shown: the tag is viewed. The first in tiling order goes first.
    core.focus_window(Some(c));
    core.send_focused_to_tags(TagMask::from_raw(0b1000));
    core.set_urgent(c, true);
    core.set_urgent(b, true);
    assert!(core.focus_urgent());
    assert_eq!(core.focused_window_id(), Some(b));
    assert!(core.focus_urgent());
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(
        core.output_view(None).map(|(_, tags)| tags.bits()),
        Some(0b1000)
    );
    assert!(!core.focus_urgent());
    Ok(())
}

fn placing(placement: NewWindowPlacement) -> Result<CompositorCore, ProtoError> {
    let mut config = TrellisConfig::default();
    config.tiling.new_window = placement;
    core_with(config)
}

#[test]
fn a_new_window_goes_to_the_end_by_default() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = three_tiles(&mut core);
    core.focus_window(Some(a));
    let d = open(&mut core);
    assert_eq!(core.window_order, [a, b, c, d]);
    Ok(())
}

#[test]
fn as_master_a_new_window_goes_to_the_front() -> Result<(), ProtoError> {
    let mut core = placing(NewWindowPlacement::Master)?;
    let (a, b, c) = three_tiles(&mut core);
    assert_eq!(core.window_order, [c, b, a]);
    assert_eq!(core.focused_window_id(), Some(c));
    assert!(at(&core, c).is_some_and(|r| at(&core, a).is_some_and(|other| r.x < other.x)));
    Ok(())
}

#[test]
fn after_the_focused_one_a_new_window_goes_right_behind_it() -> Result<(), ProtoError> {
    let mut core = placing(NewWindowPlacement::AfterFocused)?;
    let (a, b, c) = three_tiles(&mut core);
    assert_eq!(core.window_order, [a, b, c]);
    core.focus_window(Some(a));
    let behind = open(&mut core);
    assert_eq!(core.window_order, [a, behind, b, c]);
    // Nothing focused, or a floating window: the end.
    core.focus_window(None);
    let unfocused = open(&mut core);
    assert_eq!(core.window_order, [a, behind, b, c, unfocused]);
    assert!(float_at(&mut core, a, rect(100, 100, 200, 100)).is_some());
    let last = open(&mut core);
    assert_eq!(core.window_order, [a, behind, b, c, unfocused, last]);
    // The focused window is on another output, or on tags the new one is not on: the end.
    core.connect_output(B, BESIDE);
    core.focused_output = Some(B.to_owned());
    core.focus_window(None);
    core.focused_output = Some(B.to_owned());
    let far = open(&mut core);
    assert_eq!(core.window_order.last(), Some(&far));
    core.focus_window(Some(behind));
    core.focused_output = Some(B.to_owned());
    let other = open(&mut core);
    assert_eq!(output_of(&core, other), Some(B));
    assert_eq!(core.window_order.last(), Some(&other));
    Ok(())
}

#[test]
fn windows_that_are_not_tiled_when_they_open_go_to_the_end_whatever_is_set()
-> Result<(), ProtoError> {
    for placement in [NewWindowPlacement::Master, NewWindowPlacement::AfterFocused] {
        let mut config = TrellisConfig::default();
        config.tiling.new_window = placement;
        config.rules.push(WindowRuleConfig {
            name: "pad".to_owned(),
            app_id_regex: Some("^pad$".to_owned()),
            title_regex: None,
            tag: None,
            floating: None,
            sticky: None,
            scratchpad: Some("pad".to_owned()),
        });
        let mut core = core_with(config)?;
        let a = open(&mut core);
        let b = open(&mut core);
        core.focus_window(Some(a));
        let dialog = core.map_window(NewWindowSpec {
            kind: WindowKind::DialogOrModal,
            ..spec("dialog")
        });
        assert!(core.floats(dialog));
        assert_eq!(core.window_order.last(), Some(&dialog), "{placement:?}");
        core.focus_window(Some(a));
        let pad = core.map_window(spec("pad"));
        assert_eq!(core.window_order.last(), Some(&pad), "{placement:?}");
        // An app that takes its terminal's place.
        core.focus_window(Some(a));
        let viewer = core.map_window(NewWindowSpec {
            parent_terminal_id: Some(a),
            ..spec("viewer")
        });
        assert_eq!(core.window_order.last(), Some(&viewer), "{placement:?}");
        let _ = b;
    }
    Ok(())
}

#[test]
fn a_rule_that_sends_a_window_to_a_tag_still_does_and_it_leads_there_as_master()
-> Result<(), ProtoError> {
    let mut config = TrellisConfig::default();
    config.tiling.new_window = NewWindowPlacement::Master;
    config.rules.push(WindowRuleConfig {
        name: "mail".to_owned(),
        app_id_regex: Some("^mail$".to_owned()),
        title_regex: None,
        tag: Some(3),
        floating: None,
        sticky: None,
        scratchpad: None,
    });
    let mut core = core_with(config)?;
    let a = open(&mut core);
    let mail = core.map_window(spec("mail"));
    assert_eq!(
        core.window_placement(mail).map(|p| p.tags.bits()),
        Some(0b100)
    );
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(core.window_order, [mail, a]);
    Ok(())
}

#[test]
fn windows_put_back_after_a_reload_keep_their_saved_order_whatever_is_set() -> Result<(), ProtoError>
{
    for placement in [
        NewWindowPlacement::End,
        NewWindowPlacement::Master,
        NewWindowPlacement::AfterFocused,
    ] {
        let mut core = placing(placement)?;
        // They come back in any order.
        let third = core.map_window_with_focus(spec("c"), false);
        let first = core.map_window_with_focus(spec("a"), false);
        let second = core.map_window_with_focus(spec("b"), false);
        for (id, slot, focused) in [(third, 2, false), (first, 0, true), (second, 1, false)] {
            core.apply_restored_window_placement(id, TagMask::TAG_ONE, slot, false, focused, true);
        }
        assert_eq!(core.window_order, [first, second, third], "{placement:?}");
        assert_eq!(core.focused_window_id(), Some(first), "{placement:?}");
    }
    Ok(())
}
