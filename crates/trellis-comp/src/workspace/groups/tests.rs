use trellis_proto::{LayoutId, ProtoError, TrellisConfig};

use super::*;
use crate::look::tabs::under_strip;
use crate::rules::WindowKind;
use crate::workspace::NewWindowSpec;

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 1200,
    height: 900,
};

fn core() -> Result<CompositorCore, ProtoError> {
    let mut core = CompositorCore::new(TrellisConfig::default())?;
    core.connect_output("one", SCREEN);
    Ok(core)
}

fn spec(kind: WindowKind) -> NewWindowSpec {
    NewWindowSpec {
        app_id: "app".to_owned(),
        title: String::new(),
        initial_size: (400, 300),
        kind,
        parent_terminal_id: None,
    }
}

/// A new window as the server opens it.
fn open(core: &mut CompositorCore) -> u64 {
    let opener = core.focused_window_id();
    let id = core.map_window(spec(WindowKind::Normal));
    let _ = core.join_opener(id, opener);
    id
}

fn listed(core: &CompositorCore) -> Vec<u64> {
    core.export_wm_state()
        .windows
        .iter()
        .map(|w| w.id)
        .collect()
}

fn at(core: &CompositorCore, id: u64) -> Option<Rect> {
    core.window_placement(id).map(|placed| placed.geometry)
}

fn tabs(core: &CompositorCore, id: u64) -> Option<(Vec<u64>, u64)> {
    core.tabs_of(id).map(|(tabs, shown)| (tabs.to_vec(), shown))
}

/// A tile `a`, and a group of `b`, `c`, `d` beside it with `d` shown and focused.
fn one_and_three(core: &mut CompositorCore) -> (u64, [u64; 3]) {
    let a = open(core);
    let b = open(core);
    assert!(core.toggle_group());
    let (c, d) = (open(core), open(core));
    (a, [b, c, d])
}

#[test]
fn new_windows_open_as_tabs_in_the_same_tile() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    let b = open(&mut core);
    let (left, right) = (at(&core, a), at(&core, b));
    assert!(core.toggle_group());
    assert_eq!(tabs(&core, b), Some((vec![b], b)));
    let c = open(&mut core);
    assert_eq!(listed(&core), [a, c]);
    // The strip takes its room from the tile, not from the neighbour.
    assert_eq!((at(&core, a), at(&core, c)), (left, right.map(under_strip)));
    assert_eq!(core.tab_strip_of(c), at(&core, c).map(strip_over));
    assert_eq!(
        core.tab_strip_of(c).map(|strip| strip.y),
        right.map(|r| r.y)
    );
    assert_eq!((core.tab_strip_of(a), core.tab_strip_of(b)), (None, None));
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(tabs(&core, b), Some((vec![b, c], c)));
    assert!(core.is_behind_tab(b) && !core.is_on_display(b));

    // Not from a window outside of the group.
    core.focus_window(Some(a));
    let d = open(&mut core);
    assert_eq!(listed(&core), [a, c, d]);
    assert_eq!(tabs(&core, d), None);
    Ok(())
}

#[test]
fn a_new_tab_comes_after_the_one_shown() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (_, [b, c, d]) = one_and_three(&mut core);
    core.focus_window(Some(b));
    let last = open(&mut core);
    assert_eq!(tabs(&core, b), Some((vec![b, last, c, d], last)));
    Ok(())
}

#[test]
fn the_setting_keeps_new_windows_out() -> Result<(), ProtoError> {
    let mut config = TrellisConfig::default();
    config.tiling.group_new_windows = false;
    let mut core = CompositorCore::new(config)?;
    core.connect_output("one", SCREEN);
    let a = open(&mut core);
    assert!(core.toggle_group());
    let b = open(&mut core);
    assert_eq!(listed(&core), [a, b]);
    Ok(())
}

#[test]
fn the_keys_go_round_the_tabs() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    let place = at(&core, d);
    for want in [b, c, d] {
        assert!(core.step_tab(true));
        assert_eq!(core.focused_window_id(), Some(want));
        assert_eq!(listed(&core), [a, want]);
        assert_eq!(at(&core, want), place);
    }
    for want in [c, b, d] {
        assert!(core.step_tab(false));
        assert_eq!(core.focused_window_id(), Some(want));
    }
    core.focus_window(Some(a));
    assert!(!core.step_tab(true), "not in a group");
    Ok(())
}

#[test]
fn closing_the_shown_tab_shows_the_one_before_it() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    core.focus_window(Some(c));
    core.unmap_window(c);
    assert_eq!(
        (core.focused_window_id(), listed(&core)),
        (Some(b), vec![a, b])
    );
    core.unmap_window(b);
    assert_eq!(
        (core.focused_window_id(), listed(&core)),
        (Some(d), vec![a, d])
    );
    assert_eq!(tabs(&core, d), None, "one window is no group");
    let last = open(&mut core);
    assert_eq!(listed(&core), [a, d, last]);
    Ok(())
}

#[test]
fn closing_a_tab_behind_changes_nothing_on_screen() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    core.focus_window(Some(a));
    let before = (at(&core, a), at(&core, d));
    core.unmap_window(b);
    assert_eq!((at(&core, a), at(&core, d)), before);
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(tabs(&core, d), Some((vec![c, d], d)));
    // The last one closes without taking the focus.
    core.unmap_window(d);
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(listed(&core), [a, c]);
    Ok(())
}

#[test]
fn a_group_taken_apart_leaves_its_windows_side_by_side() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    core.focus_window(Some(a));
    let last = open(&mut core);
    core.focus_window(Some(c));
    assert!(core.toggle_group());
    assert_eq!(listed(&core), [a, b, c, d, last]);
    assert_eq!(core.focused_window_id(), Some(c));
    assert_eq!(tabs(&core, c), None);
    let mut places: Vec<_> = [a, b, c, d, last].iter().map(|&id| at(&core, id)).collect();
    places.dedup();
    assert_eq!(places.len(), 5);
    Ok(())
}

#[test]
fn a_group_moves_as_one_and_keeps_its_place_whichever_tab_is_shown() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    assert!(core.swap_tiles(a, d));
    assert_eq!(listed(&core), [d, a]);
    let place = at(&core, d);
    assert!(core.step_tab(false));
    assert_eq!(listed(&core), [c, a]);
    assert_eq!(at(&core, c), place);

    let two = TagMask::from_raw(2);
    core.send_focused_to_tags(two);
    assert_eq!(core.focused_window_id(), Some(a));
    for id in [b, c, d] {
        assert_eq!(core.window_app_and_tags(id).map(|(_, tags)| tags), Some(2));
    }
    core.view_tags(two);
    assert_eq!(core.focused_window_id(), Some(c));
    assert!(core.step_tab(true));
    core.view_tags(TagMask::TAG_ONE);
    core.view_tags(two);
    assert_eq!(
        core.focused_window_id(),
        Some(d),
        "the tab shown is remembered"
    );
    Ok(())
}

#[test]
fn fullscreen_and_floating_belong_to_the_group() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (_, [b, c, d]) = one_and_three(&mut core);
    let tile = at(&core, d);
    assert!(core.set_fullscreen(d, true));
    assert!(core.step_tab(false));
    assert!(core.is_fullscreen(c) && !core.is_fullscreen(d));
    assert!(!core.set_fullscreen(c, false));
    assert_eq!(at(&core, c), tile);

    assert!(core.toggle_floating());
    let free = at(&core, c);
    assert_ne!(free, tile);
    assert!(core.step_tab(false));
    assert!(core.floats(b));
    assert_eq!(at(&core, b), free);
    assert!(core.toggle_floating());
    assert_eq!(at(&core, b), tile);
    Ok(())
}

#[test]
fn an_arrow_takes_a_window_out_and_puts_it_in() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    assert!(core.group_in_direction(Direction::Down));
    assert_eq!(listed(&core), [a, c, d]);
    assert_eq!(core.focused_window_id(), Some(d));
    // Up is the group: back in, after the tab that is shown.
    assert!(core.group_in_direction(Direction::Up));
    assert_eq!(tabs(&core, b), Some((vec![b, c, d], d)));
    assert!(core.group_in_direction(Direction::Left));
    assert_eq!(listed(&core), [a, d, c], "to the left is before");
    // Two single windows become a group.
    assert!(core.group_in_direction(Direction::Left));
    assert_eq!(tabs(&core, a), Some((vec![a, d], d)));
    assert_eq!(listed(&core), [d, c]);
    core.focus_window(Some(c));
    assert!(
        core.group_in_direction(Direction::Right),
        "out of the group"
    );
    core.focus_window(Some(a));
    assert_eq!(core.focused_window_id(), Some(a));
    Ok(())
}

#[test]
fn there_is_nothing_to_join_without_a_neighbour() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    assert!(!core.group_in_direction(Direction::Left));
    assert_eq!(tabs(&core, a), None);
    assert!(core.toggle_group());
    assert!(!core.group_in_direction(Direction::Left));
    assert_eq!(tabs(&core, a), Some((vec![a], a)));
    Ok(())
}

#[test]
fn the_tile_fits_the_most_demanding_tab() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    assert!(
        core.set_frame_limits(b, (900, 0), (0, 0)),
        "though it is not shown"
    );
    let wide = at(&core, d);
    assert!(wide.is_some_and(|rect| rect.width >= 900));
    let beside = at(&core, a);
    for _ in 0..3 {
        assert!(core.step_tab(true));
        assert_eq!(at(&core, a), beside, "the neighbour stays");
    }
    assert!(
        !core.set_frame_limits(c, (0, 0), (300, 300)),
        "the others have no limit"
    );
    Ok(())
}

#[test]
fn a_window_behind_a_tab_is_shown_when_it_is_asked_for() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, _, _]) = one_and_three(&mut core);
    core.focus_window(Some(a));
    core.set_urgent(b, true);
    let urgent = core
        .export_wm_state()
        .outputs
        .first()
        .map(|o| o.urgent_tags);
    assert_eq!(urgent, Some(1), "the bar tells of it");
    assert!(core.focus_urgent());
    assert_eq!(core.focused_window_id(), Some(b));
    assert_eq!(listed(&core), [a, b]);
    core.focus_window(Some(a));
    let home = trellis_proto::ai_actions::WindowMove {
        window_id: b,
        tag_mask: Some(4),
        ..Default::default()
    };
    assert!(core.step_tab(true) || core.focused_window_id() == Some(a));
    core.focus_window(Some(b));
    assert!(core.step_tab(true));
    assert!(core.place_window(&home), "moved out of the group");
    assert_eq!(tabs(&core, b), None);
    assert_eq!(core.window_app_and_tags(b).map(|(_, tags)| tags), Some(4));
    Ok(())
}

#[test]
fn a_dialog_and_a_window_of_another_tag_stay_out() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    assert!(core.toggle_group());
    let dialog = core.map_window(spec(WindowKind::DialogOrModal));
    assert!(!core.join_opener(dialog, Some(a)));
    core.focus_window(Some(a));
    // One that turns out to be a dialog leaves again, and the group still waits.
    let late = open(&mut core);
    assert_eq!(tabs(&core, a), Some((vec![a, late], late)));
    assert!(core.float_as_dialog(late));
    assert_eq!(tabs(&core, a), Some((vec![a], a)));
    assert!(core.is_on_display(a) && core.floats(late) && !core.floats(a));
    assert_eq!(core.focused_window_id(), Some(late));
    Ok(())
}

#[test]
fn a_program_takes_the_tab_of_its_terminal_and_gives_it_back() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    let started_from = |core: &mut CompositorCore, terminal: u64| {
        core.map_window(NewWindowSpec {
            parent_terminal_id: Some(terminal),
            ..spec(WindowKind::Normal)
        })
    };
    let player = started_from(&mut core, d);
    assert_eq!(tabs(&core, b), Some((vec![b, c, player], player)));
    assert_eq!(listed(&core), [a, player]);
    // It closes while it waits behind another tab, on another tag than where it began.
    assert!(core.step_tab(false));
    core.send_focused_to_tags(TagMask::from_raw(2));
    core.view_tags(TagMask::from_raw(2));
    core.unmap_window(player);
    assert_eq!(tabs(&core, b), Some((vec![b, c, d], c)));
    assert_eq!(listed(&core), [a, c]);
    assert!(core.is_behind_tab(d));

    // Started from a terminal that waits, it is shown, and so is the terminal after it.
    let player = started_from(&mut core, d);
    assert_eq!(tabs(&core, b), Some((vec![b, c, player], player)));
    assert_eq!(core.focused_window_id(), Some(player));
    core.unmap_window(player);
    assert_eq!(listed(&core), [a, d]);
    assert_eq!(core.focused_window_id(), Some(d));
    assert_eq!(core.window_app_and_tags(d).map(|(_, tags)| tags), Some(2));
    Ok(())
}

#[test]
fn a_tab_that_a_rule_floats_later_leaves_the_group() -> Result<(), ProtoError> {
    let mut config = TrellisConfig::default();
    config.rules.push(trellis_proto::config::WindowRuleConfig {
        name: "late".to_owned(),
        app_id_regex: Some("^late$".to_owned()),
        floating: Some(true),
        ..trellis_proto::config::WindowRuleConfig::default()
    });
    let mut core = CompositorCore::new(config)?;
    core.connect_output("one", SCREEN);
    let a = open(&mut core);
    assert!(core.toggle_group());
    let late = open(&mut core);
    let _ = core.update_window_metadata(late, None, Some("late".to_owned()));
    assert!(core.floats(late) && !core.floats(a));
    assert!(core.is_on_display(a));
    assert_eq!(tabs(&core, a), Some((vec![a], a)));
    Ok(())
}

#[test]
fn every_layout_takes_a_group_for_one_tile() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [_, _, d]) = one_and_three(&mut core);
    let layouts: Vec<LayoutId> = core.layout_registry().ids().collect();
    assert!(layouts.len() > 10);
    for layout in layouts {
        core.set_layout(layout);
        assert_eq!(listed(&core), [a, d], "{layout}");
        assert!(core.step_tab(true) && core.step_tab(false));
        assert_eq!(listed(&core), [a, d], "{layout}");
    }
    Ok(())
}

#[test]
fn a_group_comes_back_after_a_reload_in_any_order() -> Result<(), ProtoError> {
    let mut old = core()?;
    let (a, [b, c, d]) = one_and_three(&mut old);
    old.focus_window(Some(c));
    old.focus_window(Some(a));
    let last = open(&mut old);
    assert_eq!(listed(&old), [a, c, last]);
    let saved: Vec<(usize, u64, Option<SavedTab>)> = old
        .windows_with_tabs()
        .into_iter()
        .enumerate()
        .map(|(slot, id)| (slot, id, old.saved_tab(id)))
        .collect();
    assert_eq!(saved.len(), 5);

    // Every rotation, forwards and backwards.
    for turn in 0..10 {
        let mut order = saved.clone();
        order.rotate_left(turn % 5);
        if turn >= 5 {
            order.reverse();
        }
        let mut core = self::core()?;
        let mut now = std::collections::BTreeMap::new();
        for (slot, was, tab) in order {
            let id = core.map_window_with_focus(spec(WindowKind::Normal), false);
            now.insert(was, id);
            core.apply_restored_window_placement(id, TagMask::TAG_ONE, slot, false, was == a, true);
            if let Some(tab) = tab {
                core.rejoin_group(id, tab);
            }
        }
        let new = |ids: &[u64]| -> Vec<u64> {
            ids.iter().filter_map(|id| now.get(id).copied()).collect()
        };
        assert_eq!(listed(&core), new(&[a, c, last]), "turn {turn}");
        let anchor = new(&[c]).first().copied().unwrap_or_default();
        assert_eq!(
            tabs(&core, anchor),
            Some((new(&[b, c, d]), anchor)),
            "turn {turn}"
        );
        assert_eq!(
            core.focused_window_id(),
            new(&[a]).first().copied(),
            "turn {turn}"
        );
    }
    Ok(())
}

#[test]
fn windows_of_a_scene_gather_in_any_order() -> Result<(), ProtoError> {
    let mut core = core()?;
    let beside = open(&mut core);
    let (last, first, seen) = (open(&mut core), open(&mut core), open(&mut core));
    let place = at(&core, last);
    core.gather_tab(last, 2, false, &[]);
    assert_eq!(tabs(&core, last), None, "a group of one");
    core.gather_tab(first, 0, false, &[(last, 2)]);
    assert_eq!(tabs(&core, last), Some((vec![first, last], last)));
    core.gather_tab(seen, 1, true, &[(last, 2), (first, 0)]);
    let all = Some((vec![first, seen, last], seen));
    assert_eq!(tabs(&core, last), all);
    assert_eq!(core.focused_window_id(), Some(seen));
    assert_eq!(listed(&core).len(), 2);
    assert_ne!(at(&core, seen), place, "no room for the strip");
    // Started again, nothing changes.
    core.gather_tab(first, 0, false, &[(last, 2), (seen, 1)]);
    assert_eq!(tabs(&core, last), all);

    // Not one that floats or that the user took to another tag.
    core.focus_window(Some(beside));
    let _ = core.toggle_floating();
    core.gather_tab(beside, 3, true, &[(last, 2)]);
    assert_eq!(tabs(&core, beside), None);
    let away = open(&mut core);
    core.settle_in_scene(away, TagMask::from_raw(4), false, &[]);
    core.gather_tab(away, 3, true, &[(last, 2)]);
    assert_eq!(tabs(&core, away), None);
    Ok(())
}

#[test]
fn tabs_change_places_and_windows_drop_between_them() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    assert!(core.move_tab(d, 0));
    assert!(!core.move_tab(d, 0), "it is there already");
    assert!(!core.move_tab(a, 0), "in no group");
    assert_eq!(tabs(&core, d), Some((vec![d, b, c], d)));
    assert!(core.move_tab(d, 9));
    assert_eq!(tabs(&core, d), Some((vec![b, c, d], d)));
    assert!(!core.drop_on_tabs(b, d, 0), "a tab already");
    assert!(core.drop_on_tabs(a, d, 1));
    assert_eq!(tabs(&core, d), Some((vec![b, a, c, d], a)));
    assert_eq!(listed(&core), [a]);
    assert!(core.lift_tab(a));
    assert_eq!(tabs(&core, d), Some((vec![b, c, d], b)));
    assert_eq!(listed(&core), [b, a]);
    Ok(())
}

#[test]
fn a_group_dropped_on_another_brings_all_its_tabs() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, [b, c, d]) = one_and_three(&mut core);
    core.focus_window(Some(a));
    assert!(core.toggle_group());
    let fifth = open(&mut core);
    assert_eq!(tabs(&core, a), Some((vec![a, fifth], fifth)));
    assert!(!core.drop_on_tabs(fifth, a, 0), "its own group");
    assert!(core.drop_on_tabs(fifth, d, 1));
    assert_eq!(tabs(&core, b), Some((vec![b, a, fifth, c, d], fifth)));
    assert_eq!(listed(&core), [fifth]);
    assert_eq!(core.focused_window_id(), Some(fifth));
    // Every one of them can still be seen and taken out.
    for _ in 0..5 {
        assert!(core.step_tab(true));
    }
    assert!(core.lift_tab(fifth));
    assert_eq!(tabs(&core, b), Some((vec![b, a, c, d], a)));
    assert_eq!(listed(&core).len(), 2);
    Ok(())
}

#[test]
fn a_floating_window_dropped_on_tabs_is_tiled_with_them() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (_, [b, c, d]) = one_and_three(&mut core);
    let loose = core.map_window(spec(WindowKind::DialogOrModal));
    let strip = core.tab_strip_of(d).unwrap_or(SCREEN);
    let on_strip = (f64::from(strip.x + 5), f64::from(strip.y + 5));
    assert_eq!(core.tabs_beneath(loose, on_strip), Some(d));
    assert_eq!(core.tabs_beneath(d, on_strip), None, "its own");
    let below = (on_strip.0, on_strip.1 + 100.0);
    assert_eq!(
        core.tabs_beneath(loose, below),
        None,
        "the window, not its tabs"
    );
    // Another window in between.
    let lid = core.map_window(spec(WindowKind::DialogOrModal));
    let _ = core.set_floating_geometry(lid, strip);
    assert_eq!(core.tabs_beneath(loose, on_strip), None);
    core.unmap_window(lid);

    assert!(core.drop_on_tabs(loose, d, 0));
    assert_eq!(tabs(&core, d), Some((vec![loose, b, c, d], loose)));
    assert!(!core.floats(loose));
    Ok(())
}

#[test]
fn the_tabs_of_a_floating_group_stay_in_reach() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = open(&mut core);
    assert!(core.toggle_floating());
    let top = core.work_area_of(a).map_or(0, |area| area.y);
    let high = Rect {
        x: 50,
        y: top,
        width: 400,
        height: 300,
    };
    let _ = core.set_floating_geometry(a, high);
    assert_eq!(at(&core, a), Some(high), "no tabs yet");
    assert!(core.toggle_group());
    assert_eq!(core.tab_strip_of(a).map(|strip| strip.y), Some(top));
    let _ = core.set_floating_geometry(a, Rect { y: -200, ..high });
    assert_eq!(core.tab_strip_of(a).map(|strip| strip.y), Some(top));
    Ok(())
}
