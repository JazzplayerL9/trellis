use trellis_proto::config::WindowRuleConfig;
use trellis_proto::{LayoutKind, ProtoError, Rect, TrellisConfig, WmState};

use super::*;
use crate::actions::{ActionOutcome, CompositorAction};
use crate::rules::WindowKind;
use crate::tags::TagMask;
use crate::workspace::NewWindowSpec;

const OUT: &str = "eDP-1";
const OTHER: &str = "HDMI-A-1";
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

fn spec(app_id: &str, kind: WindowKind) -> NewWindowSpec {
    NewWindowSpec {
        app_id: app_id.to_owned(),
        title: String::new(),
        initial_size: (400, 300),
        kind,
        parent_terminal_id: None,
    }
}

fn tiled(core: &mut CompositorCore) -> u64 {
    core.map_window(spec("app", WindowKind::Normal))
}

fn dialog(core: &mut CompositorCore) -> u64 {
    core.map_window(spec("app", WindowKind::DialogOrModal))
}

fn tag(n: u8) -> TagMask {
    TagMask::from_tag(n).unwrap_or(TagMask::TAG_ONE)
}

/// A further tap of `D` with `Super+Ctrl` still held: one step on.
fn key(core: &mut CompositorCore) -> ActionOutcome {
    core.step_show_desktop()
        .map_or(ActionOutcome::NoOp, |_| ActionOutcome::RelayoutRequired)
}

/// A new press of the key, and what the AI or a button would do.
fn press(core: &mut CompositorCore) -> ActionOutcome {
    core.execute_action(CompositorAction::ShowDesktop)
}

/// Everything that makes up "where the windows are": the exported state with the step taken
/// out, the stacking order, and what is above a fullscreen window.
type Arrangement = (WmState, Vec<(u64, usize, bool, bool)>);

fn arrangement(core: &CompositorCore) -> Arrangement {
    let wm = core.export_wm_state();
    let order = wm
        .windows
        .iter()
        .map(|w| {
            (
                w.id,
                core.stack_position(w.id),
                core.is_above_fullscreen(w.id),
                core.is_fullscreen(w.id),
            )
        })
        .collect();
    (wm, order)
}

/// The arrangement of a core that shows its desktop, as it would be without that: the same
/// but for the step and the focus.
fn behind_the_desktop(core: &CompositorCore, focus: Option<u64>) -> Arrangement {
    let (mut wm, order) = arrangement(core);
    let focused = wm.windows.iter().find(|w| Some(w.id) == focus).cloned();
    wm.focused_window_id = focus;
    for out in &mut wm.outputs {
        out.show_desktop = ShowDesktop::Off;
        if focused.as_ref().is_some_and(|w| w.output == out.name) {
            out.focused_title = focused.as_ref().map(|w| w.title.clone());
            out.focused_app_id = focused.as_ref().map(|w| w.app_id.clone());
        }
    }
    (wm, order)
}

fn shown(core: &CompositorCore) -> Vec<u64> {
    let wm = core.export_wm_state();
    wm.windows
        .iter()
        .map(|w| w.id)
        .filter(|&id| core.is_window_shown(id))
        .collect()
}

#[test]
fn the_key_steps_through_and_back_and_nothing_has_moved() -> Result<(), ProtoError> {
    type Arrange = fn(&mut CompositorCore);
    let arrangements: [(&str, Arrange); 5] = [
        ("tiled", |_| {}),
        ("monocle", |core| core.set_layout(LayoutKind::Monocle)),
        ("floating layout", |core| {
            core.set_layout(LayoutKind::Floating);
        }),
        ("a dialog raised over tiles", |core| {
            let first = dialog(core);
            let _ = dialog(core);
            let _ = core.raise_window(first);
            core.focus_window(Some(first));
        }),
        ("fullscreen with a dialog above it", |core| {
            let _ = core.toggle_fullscreen();
            let _ = dialog(core);
        }),
    ];
    for (name, arrange) in arrangements {
        let mut core = core()?;
        let (_, _, c) = (tiled(&mut core), tiled(&mut core), tiled(&mut core));
        core.adjust_mfact(0.1);
        arrange(&mut core);
        let before = arrangement(&core);
        let focus = core.focused_window_id();
        assert!(focus.is_some(), "{name}");
        assert_eq!(shown(&core).len(), before.0.windows.len(), "{name}");

        for step in [ShowDesktop::Widgets, ShowDesktop::Wallpaper] {
            assert_eq!(key(&mut core), ActionOutcome::RelayoutRequired, "{name}");
            assert_eq!(core.show_desktop(OUT), step, "{name}");
            let wm = core.export_wm_state();
            assert_eq!(wm.outputs.first().map(|o| o.show_desktop), Some(step));
            assert_eq!(
                wm.outputs
                    .first()
                    .map(trellis_proto::OutputState::window_tags),
                Some(0)
            );
            assert_eq!(wm.fullscreen_window_on(OUT), None, "{name}");
            assert_eq!(shown(&core), Vec::<u64>::new(), "{name}");
            // The keyboard is nowhere, and keys that act on the focused window find none.
            assert_eq!(core.focused_window_id(), None, "{name}");
            for action in [
                CompositorAction::CloseFocused,
                CompositorAction::ToggleFullscreen,
                CompositorAction::ToggleFloating,
            ] {
                assert_eq!(core.execute_action(action), ActionOutcome::NoOp, "{name}");
            }
            core.send_focused_to_tags(tag(5));
            // Everything else is exactly as it was, behind the desktop.
            assert_eq!(
                behind_the_desktop(&core, focus),
                before,
                "{name} at {step:?}"
            );
        }

        assert_eq!(key(&mut core), ActionOutcome::RelayoutRequired, "{name}");
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Off, "{name}");
        assert_eq!(arrangement(&core), before, "{name}");
        assert_eq!(core.focused_window_id(), focus, "{name}");
        // Focus history too: closing the focused window goes where it would have gone.
        let mut plain = core.clone();
        let _ = c;
        if let Some(id) = focus {
            core.unmap_window(id);
            plain.unmap_window(id);
            assert_eq!(core.focused_window_id(), plain.focused_window_id());
        }
    }
    Ok(())
}

#[test]
fn a_new_press_shows_the_widgets_or_goes_straight_back_from_either_step() -> Result<(), ProtoError>
{
    let mut core = core()?;
    let (_, b) = (tiled(&mut core), tiled(&mut core));
    let before = arrangement(&core);

    // Tap, let go, tap: the windows and the widgets, to and fro.
    for _ in 0..2 {
        assert_eq!(press(&mut core), ActionOutcome::RelayoutRequired);
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
        assert_eq!(core.focused_window_id(), None);
        assert_eq!(press(&mut core), ActionOutcome::RelayoutRequired);
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
        assert_eq!(arrangement(&core), before);
    }

    // Held on to the bare wallpaper, let go there, and a new press: back, not round.
    let _ = press(&mut core);
    let _ = key(&mut core);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Wallpaper);
    assert_eq!(press(&mut core), ActionOutcome::RelayoutRequired);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(arrangement(&core), before);
    assert_eq!(core.focused_window_id(), Some(b));

    // Held all the way round: back at the windows, and a new press starts again.
    let _ = press(&mut core);
    let _ = key(&mut core);
    let _ = key(&mut core);
    assert_eq!(arrangement(&core), before);
    let _ = key(&mut core);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    Ok(())
}

#[test]
fn without_an_output_the_key_does_nothing() -> Result<(), ProtoError> {
    let mut core = CompositorCore::new(TrellisConfig::default())?;
    assert_eq!(key(&mut core), ActionOutcome::NoOp);
    assert_eq!(press(&mut core), ActionOutcome::NoOp);
    assert_eq!(core.show_desktop("nowhere"), ShowDesktop::Off);
    assert!(!core.end_show_desktop("nowhere"));
    Ok(())
}

#[test]
fn an_empty_desktop_steps_too_and_gives_nobody_the_focus() -> Result<(), ProtoError> {
    let mut core = core()?;
    for step in [
        ShowDesktop::Widgets,
        ShowDesktop::Wallpaper,
        ShowDesktop::Off,
    ] {
        assert_eq!(key(&mut core), ActionOutcome::RelayoutRequired);
        assert_eq!(core.show_desktop(OUT), step);
        assert_eq!(core.focused_window_id(), None);
    }
    // Nobody had the focus before, so nobody gets it afterwards either.
    let a = tiled(&mut core);
    core.focus_window(None);
    let _ = key(&mut core);
    assert!(core.end_show_desktop(OUT));
    assert_eq!(core.focused_window_id(), None);
    assert!(core.is_window_shown(a));
    Ok(())
}

#[test]
fn a_new_window_in_view_ends_it_at_either_step_and_gets_the_focus() -> Result<(), ProtoError> {
    for presses in [1, 2] {
        let mut core = core()?;
        let (a, b) = (tiled(&mut core), tiled(&mut core));
        for _ in 0..presses {
            let _ = key(&mut core);
        }
        let mut plain = core.clone();
        let _ = plain.end_show_desktop(OUT);
        let new = tiled(&mut core);
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
        assert_eq!(shown(&core), vec![a, b, new]);
        assert_eq!(core.focused_window_id(), Some(new));
        // Exactly what opening it among the shown windows gives.
        let same = tiled(&mut plain);
        assert_eq!(same, new);
        assert_eq!(arrangement(&core), arrangement(&plain));
        // Closing it goes back to the window that had the focus before all of this.
        core.unmap_window(new);
        assert_eq!(core.focused_window_id(), Some(b));
    }
    Ok(())
}

#[test]
fn a_new_window_that_takes_no_focus_ends_it_and_the_old_focus_is_back() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    core.focus_window(Some(a));
    let _ = key(&mut core);
    let quiet = core.map_window_with_focus(spec("app", WindowKind::Normal), false);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a, b, quiet]);
    assert_eq!(core.focused_window_id(), Some(a));
    Ok(())
}

#[test]
fn a_dialog_of_a_window_out_of_view_ends_it() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = tiled(&mut core);
    let _ = key(&mut core);
    let asks = dialog(&mut core);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a, asks]);
    assert_eq!(core.focused_window_id(), Some(asks));
    Ok(())
}

#[test]
fn a_window_that_opens_on_another_tag_does_not_end_it() -> Result<(), ProtoError> {
    let mut config = TrellisConfig::default();
    config.rules.push(WindowRuleConfig {
        name: "elsewhere".to_owned(),
        app_id_regex: Some("^mail$".to_owned()),
        title_regex: None,
        sticky: None,
        floating: None,
        scratchpad: None,
        tag: Some(4),
    });
    let mut core = CompositorCore::new(config)?;
    core.connect_output(OUT, SCREEN);
    let a = tiled(&mut core);
    let _ = key(&mut core);
    let mail = core.map_window(spec("mail", WindowKind::Normal));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    assert_eq!(core.focused_window_id(), None);
    assert_eq!(shown(&core), Vec::<u64>::new());
    // Marking a window urgent, closing one and moving one by id do not end it either.
    core.set_urgent(a, true);
    core.unmap_window(mail);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    assert_eq!(core.focused_window_id(), None);
    Ok(())
}

#[test]
fn focusing_a_window_ends_it_and_that_window_has_the_focus() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b, c) = (tiled(&mut core), tiled(&mut core), tiled(&mut core));
    assert_eq!(core.focused_window_id(), Some(c));
    let _ = key(&mut core);
    let _ = key(&mut core);
    // An accepted activation request and the AI's "focus window" come this way.
    assert!(core.show_and_focus_window(a));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(shown(&core), vec![a, b, c]);
    // The tag in view is still the one it was: nothing was switched to show it.
    let wm = core.export_wm_state();
    assert_eq!(wm.outputs.first().map(|o| o.selected_tags), Some(1));

    let _ = key(&mut core);
    core.focus_window(Some(b));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(core.focused_window_id(), Some(b));
    Ok(())
}

#[test]
fn focusing_a_window_on_two_tags_does_not_switch_the_view() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = tiled(&mut core);
    core.toggle_view_tags(tag(2));
    core.send_focused_to_tags(TagMask::from_raw(0b10));
    let _ = key(&mut core);
    assert!(core.show_and_focus_window(a));
    let wm = core.export_wm_state();
    assert_eq!(wm.outputs.first().map(|o| o.selected_tags), Some(0b11));
    assert_eq!(core.focused_window_id(), Some(a));
    Ok(())
}

#[test]
fn focusing_a_window_on_a_tag_not_in_view_goes_there() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = tiled(&mut core);
    core.view_tags(tag(3));
    let b = tiled(&mut core);
    let _ = key(&mut core);
    // Only focusing it would not show it, so the desktop stays.
    core.focus_window(Some(a));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    core.focus_window(None);
    assert!(core.show_and_focus_window(a));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a]);
    assert_eq!(core.focused_window_id(), Some(a));
    let _ = b;
    Ok(())
}

#[test]
fn viewing_a_tag_ends_it_even_the_same_one() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    core.focus_window(Some(a));
    let before = arrangement(&core);

    let _ = key(&mut core);
    core.view_tags(tag(1));
    assert_eq!(arrangement(&core), before);

    let _ = key(&mut core);
    core.view_tags(tag(2));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(core.focused_window_id(), None);
    // Coming back finds the tag as it was left, not a desktop.
    core.view_tags(tag(1));
    assert_eq!(arrangement(&core), before);

    let _ = key(&mut core);
    core.toggle_view_tags(tag(2));
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a, b]);
    assert_eq!(core.focused_window_id(), Some(a));
    Ok(())
}

#[test]
fn a_focus_key_brings_the_windows_back_with_the_focus_where_it_was() -> Result<(), ProtoError> {
    for forward in [true, false] {
        let mut core = core()?;
        let (a, b, c) = (tiled(&mut core), tiled(&mut core), tiled(&mut core));
        core.focus_window(Some(b));
        let before = arrangement(&core);
        let _ = key(&mut core);
        core.cycle_focus(forward);
        assert_eq!(arrangement(&core), before);
        // The next press steps from there, as always.
        core.cycle_focus(forward);
        let next = if forward { c } else { a };
        assert_eq!(core.focused_window_id(), Some(next));
    }
    Ok(())
}

#[test]
fn an_arrow_and_super_tab_bring_the_windows_back_first_and_go_on_from_there()
-> Result<(), ProtoError> {
    use crate::direction::Direction;
    use crate::window_keys::WindowAction;
    for action in [
        WindowAction::Focus(Direction::Right),
        WindowAction::Switch { backward: false },
    ] {
        let mut core = core()?;
        let first = tiled(&mut core);
        let second = tiled(&mut core);
        core.focus_window(Some(first));
        let _ = press(&mut core);
        let chosen = core.execute_action(CompositorAction::Window(action));
        assert_eq!(chosen, ActionOutcome::RelayoutRequired);
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Off, "{action:?}");
        assert_eq!(core.focused_window_id(), Some(first), "{action:?}");
        let _ = core.execute_action(CompositorAction::Window(action));
        assert_eq!(core.focused_window_id(), Some(second), "{action:?}");
        // The keys that change a window find none to change.
        let _ = press(&mut core);
        let swapped = core.execute_action(CompositorAction::Window(WindowAction::SwapNext));
        assert_eq!(swapped, ActionOutcome::NoOp);
        assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    }
    Ok(())
}

#[test]
fn showing_a_scratchpad_ends_it() -> Result<(), ProtoError> {
    let mut config = TrellisConfig::default();
    config.rules.push(WindowRuleConfig {
        name: "pad".to_owned(),
        app_id_regex: Some("^pad$".to_owned()),
        title_regex: None,
        sticky: None,
        floating: Some(true),
        scratchpad: Some("terminal".to_owned()),
        tag: None,
    });
    let mut core = CompositorCore::new(config)?;
    core.connect_output(OUT, SCREEN);
    let a = tiled(&mut core);
    let pad = core.map_window(spec("pad", WindowKind::Normal));
    core.toggle_scratchpad("terminal");
    assert_eq!(shown(&core), vec![a]);
    let _ = key(&mut core);
    core.toggle_scratchpad("terminal");
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a, pad]);
    assert_eq!(core.focused_window_id(), Some(pad));
    Ok(())
}

#[test]
fn the_focus_goes_to_the_tags_choice_when_its_window_closed_meanwhile() -> Result<(), ProtoError> {
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    assert_eq!(core.focused_window_id(), Some(b));
    let _ = key(&mut core);
    core.unmap_window(b);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Widgets);
    assert_eq!(core.focused_window_id(), None);
    let _ = key(&mut core);
    let _ = key(&mut core);
    assert_eq!(core.focused_window_id(), Some(a));
    Ok(())
}

#[test]
fn each_output_has_its_own_and_the_other_keeps_its_windows() -> Result<(), ProtoError> {
    let mut core = core()?;
    let a = tiled(&mut core);
    core.connect_output(OTHER, Rect { x: 1200, ..SCREEN });
    assert!(core.view_tags_on(OTHER, tag(1)));
    let b = tiled(&mut core);
    assert_eq!(core.focused_window_id(), Some(b));

    let _ = key(&mut core);
    assert_eq!(core.show_desktop(OTHER), ShowDesktop::Widgets);
    assert_eq!(core.show_desktop(OUT), ShowDesktop::Off);
    assert_eq!(shown(&core), vec![a]);
    assert_eq!(core.focused_window_id(), None);

    // The user goes on working on the first output.
    core.focus_window(Some(a));
    assert_eq!(core.show_desktop(OTHER), ShowDesktop::Widgets);
    // Ending it over there does not take the keyboard away from here.
    assert!(core.end_show_desktop(OTHER));
    assert_eq!(core.focused_window_id(), Some(a));
    assert_eq!(shown(&core), vec![a, b]);

    // Unplugging an output that shows its desktop loses no window.
    assert!(core.view_tags_on(OTHER, tag(1)));
    let _ = key(&mut core);
    core.disconnect_output(OTHER);
    assert_eq!(shown(&core), vec![a, b]);
    assert_eq!(core.show_desktop(OTHER), ShowDesktop::Off);
    Ok(())
}

#[test]
fn a_window_out_of_view_may_become_fullscreen_and_covers_when_it_is_back() -> Result<(), ProtoError>
{
    let mut core = core()?;
    let (a, b) = (tiled(&mut core), tiled(&mut core));
    let _ = key(&mut core);
    // A video that goes fullscreen by itself behind the desktop, as on a tag not in view.
    assert!(core.set_fullscreen(b, true));
    assert_eq!(core.export_wm_state().fullscreen_window_on(OUT), None);
    let _ = key(&mut core);
    let _ = key(&mut core);
    assert_eq!(core.focused_window_id(), Some(b));
    assert_eq!(core.export_wm_state().fullscreen_window_on(OUT), Some(b));
    let _ = a;
    Ok(())
}
