use trellis_proto::config::{NewWindowPlacement, WindowRuleConfig};
use trellis_proto::window_place::Length;
use trellis_proto::{LayoutId, ProtoError, TrellisConfig};

use super::*;
use crate::workspace::NewWindowSpec;

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 1200,
    height: 900,
};

fn rule(app: &str) -> WindowRuleConfig {
    WindowRuleConfig {
        name: app.to_owned(),
        app_id_regex: Some(format!("^{app}$")),
        ..WindowRuleConfig::default()
    }
}

fn core_with(
    rules: Vec<WindowRuleConfig>,
    change: impl FnOnce(&mut TrellisConfig),
) -> Result<CompositorCore, ProtoError> {
    let mut config = TrellisConfig {
        rules,
        ..TrellisConfig::default()
    };
    config.bar.enabled = false;
    change(&mut config);
    let mut core = CompositorCore::new(config)?;
    core.connect_output("one", SCREEN);
    Ok(core)
}

/// A new window as the server opens it, with the focus or without.
fn open_as(core: &mut CompositorCore, app: &str, kind: WindowKind, focus: bool) -> u64 {
    let opener = core.focused_window_id();
    let spec = NewWindowSpec {
        app_id: app.to_owned(),
        title: String::new(),
        initial_size: (640, 480),
        kind,
        parent_terminal_id: None,
    };
    let id = core.map_window_with_focus(spec, focus);
    let _ = core.join_by_rules(id, opener.filter(|_| focus));
    id
}

fn open(core: &mut CompositorCore, app: &str) -> u64 {
    open_as(core, app, WindowKind::Normal, true)
}

fn listed(core: &CompositorCore) -> Vec<u64> {
    let state = core.export_wm_state();
    state.windows.iter().map(|win| win.id).collect()
}

fn at(core: &CompositorCore, id: u64) -> Option<(i32, i32, u32, u32)> {
    let placed = core.window_placement(id)?.geometry;
    Some((placed.x, placed.y, placed.width, placed.height))
}

fn tabs(core: &CompositorCore, id: u64) -> Option<(Vec<u64>, u64)> {
    core.tabs_of(id).map(|(tabs, shown)| (tabs.to_vec(), shown))
}

fn calculator() -> WindowRuleConfig {
    WindowRuleConfig {
        floating: Some(true),
        size: Some([Length::Pixels(300), Length::Percent("50%".to_owned())]),
        place: Some(FloatPlace::Spot(Spot::BottomRight)),
        ..rule("calc")
    }
}

#[test]
fn a_floating_window_opens_at_its_size_and_place() -> Result<(), ProtoError> {
    let mut core = core_with(vec![calculator()], |_| {})?;
    let margin = core.float_margin();
    assert_eq!(margin, 10);
    let calc = open(&mut core, "calc");
    let corner = Some((890, 440, 300, 450));
    assert_eq!(at(&core, calc), corner);
    let _ = core.center_rule_floated_window(calc);
    assert_eq!(at(&core, calc), corner, "the server asks again");

    // It is the user's from then on.
    let moved = Rect {
        x: 50,
        y: 60,
        width: 320,
        height: 200,
    };
    let _ = core.set_floating_geometry(calc, moved);
    let _ = open(&mut core, "other");
    let _ = core.update_window_metadata(calc, Some("2 + 2".to_owned()), None);
    assert_eq!(at(&core, calc), Some((50, 60, 320, 200)));
    Ok(())
}

#[test]
fn a_window_too_large_for_its_rule_still_ends_in_the_corner() -> Result<(), ProtoError> {
    let mut core = core_with(vec![calculator()], |_| {})?;
    let calc = open(&mut core, "calc");
    let _ = core.set_frame_limits(calc, (500, 0), (0, 400));
    let _ = core.center_rule_floated_window(calc);
    assert_eq!(at(&core, calc), Some((690, 490, 500, 400)));
    Ok(())
}

#[test]
fn a_dialog_that_sizes_itself_gets_the_place_but_not_over_its_parent() -> Result<(), ProtoError> {
    let mut core = core_with(vec![calculator()], |_| {})?;
    let calc = open_as(&mut core, "calc", WindowKind::DialogOrModal, true);
    assert!(core.place_dialog(calc, (200, 100), None));
    assert_eq!(at(&core, calc), Some((990, 790, 200, 100)));
    let about = open_as(&mut core, "calc", WindowKind::DialogOrModal, true);
    let _ = core.place_dialog(about, (100, 60), Some(calc));
    assert_eq!(at(&core, about), Some((1040, 810, 100, 60)));
    Ok(())
}

#[test]
fn a_tiled_window_takes_its_place_when_it_floats() -> Result<(), ProtoError> {
    let tiled = WindowRuleConfig {
        floating: None,
        ..calculator()
    };
    let mut core = core_with(vec![tiled], |_| {})?;
    let calc = open(&mut core, "calc");
    assert!(!core.floats(calc));
    assert!(core.toggle_floating());
    assert_eq!(at(&core, calc), Some((890, 440, 300, 450)));
    Ok(())
}

#[test]
fn the_floating_layout_uses_the_place_too() -> Result<(), ProtoError> {
    let tiled = WindowRuleConfig {
        floating: None,
        ..calculator()
    };
    let mut core = core_with(vec![tiled], |_| {})?;
    core.set_layout(LayoutId::FLOATING);
    let calc = open(&mut core, "calc");
    core.place_new_window(calc);
    assert_eq!(at(&core, calc), Some((890, 440, 300, 450)));
    Ok(())
}

#[test]
fn the_master_of_a_rule_keeps_the_large_tile() -> Result<(), ProtoError> {
    let slicer = WindowRuleConfig {
        slot: Some(TileSlot::Master),
        ..rule("slicer")
    };
    for new_window in [NewWindowPlacement::End, NewWindowPlacement::Master] {
        let mut core = core_with(vec![slicer.clone()], |config| {
            config.tiling.new_window = new_window;
        })?;
        let _ = open(&mut core, "a");
        let first = open(&mut core, "slicer");
        assert_eq!(listed(&core).first(), Some(&first));
        let _ = open(&mut core, "b");
        let _second = open(&mut core, "slicer");
        assert_eq!(listed(&core).first(), Some(&first), "{new_window:?}");
    }
    Ok(())
}

#[test]
fn a_window_for_the_side_leaves_the_large_tile_to_others() -> Result<(), ProtoError> {
    let chat = WindowRuleConfig {
        slot: Some(TileSlot::Side),
        share: Some(2.0),
        ..rule("chat")
    };
    for new_window in [NewWindowPlacement::End, NewWindowPlacement::Master] {
        let mut core = core_with(vec![chat.clone()], |config| {
            config.tiling.new_window = new_window;
        })?;
        let chat = open(&mut core, "chat");
        let work = open(&mut core, "work");
        assert_eq!(listed(&core), [work, chat], "{new_window:?}");
        let second = open(&mut core, "chat");
        assert_eq!(listed(&core).first(), Some(&work), "{new_window:?}");
        assert!(listed(&core).contains(&second));
    }
    Ok(())
}

#[test]
fn a_share_is_measured_against_the_neighbours() -> Result<(), ProtoError> {
    let chat = WindowRuleConfig {
        share: Some(2.0),
        ..rule("chat")
    };
    let mut core = core_with(vec![chat], |_| {})?;
    let _work = open(&mut core, "work");
    let (chat, other) = (open(&mut core, "chat"), open(&mut core, "other"));
    // Each tile has one gap with it.
    let gap = u32::from(core.config.tiling.inner_gap_px);
    let height = |id| at(&core, id).map(|rect| rect.3.saturating_add(gap));
    assert_eq!(
        height(chat),
        height(other).map(|short| short.saturating_mul(2))
    );
    assert!(height(chat).is_some());
    Ok(())
}

fn terminals() -> WindowRuleConfig {
    WindowRuleConfig {
        tabs: Some(true),
        ..rule("foot")
    }
}

#[test]
fn windows_of_a_tab_rule_find_each_other() -> Result<(), ProtoError> {
    let mut core = core_with(vec![terminals()], |config| {
        // The rule counts, whatever the setting for everything else.
        config.tiling.group_new_windows = false;
    })?;
    let first = open(&mut core, "foot");
    assert_eq!(tabs(&core, first), None, "nothing to share with");
    let web = open(&mut core, "web");
    let second = open(&mut core, "foot");
    assert_eq!(tabs(&core, first), Some((vec![first, second], second)));
    assert_eq!(core.focused_window_id(), Some(second));
    assert_eq!(listed(&core), [second, web]);

    // One that does not get the focus takes neither it nor the view.
    let third = open_as(&mut core, "foot", WindowKind::Normal, false);
    assert_eq!(tabs(&core, third).map(|(_, shown)| shown), Some(second));
    assert!(core.is_behind_tab(third));
    assert_eq!(core.focused_window_id(), Some(second));

    // Another workspace has its own.
    assert!(core.view_tags_on("one", crate::tags::TagMask::from_raw(2)));
    let elsewhere = open(&mut core, "foot");
    assert_eq!(tabs(&core, elsewhere), None);
    Ok(())
}

#[test]
fn a_rule_keeps_a_window_out_of_the_tabs() -> Result<(), ProtoError> {
    let player = WindowRuleConfig {
        tabs: Some(false),
        ..rule("player")
    };
    let mut core = core_with(vec![player], |_| {})?;
    let first = open(&mut core, "foot");
    assert!(core.toggle_group());
    let player = open(&mut core, "player");
    assert_eq!(tabs(&core, player), None);
    core.focus_window(Some(first));
    let other = open(&mut core, "other");
    assert_eq!(tabs(&core, first), Some((vec![first, other], other)));
    Ok(())
}

#[test]
fn a_window_opens_on_its_screen_or_moves_there_later() -> Result<(), ProtoError> {
    let mail = WindowRuleConfig {
        output: Some("two".to_owned()),
        ..rule("mail")
    };
    let second = Rect { x: 1200, ..SCREEN };
    let mut core = core_with(vec![mail], |_| {})?;
    let early = open(&mut core, "mail");
    let screen = |core: &CompositorCore, id| core.window_output_view(id).map(|(name, _)| name);
    assert_eq!(screen(&core, early).as_deref(), Some("one"));
    core.connect_output("two", second);
    assert_eq!(screen(&core, early).as_deref(), Some("two"));
    let other = open(&mut core, "other");
    let late = open(&mut core, "mail");
    assert_eq!(screen(&core, late).as_deref(), Some("two"));
    assert!(screen(&core, other).is_some());
    Ok(())
}
