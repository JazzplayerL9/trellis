//! What the keys do that choose and move windows. Which chords they have is in
//! [`crate::key_table`], with all others. The actions are ordinary [`CompositorAction`]s
//! (`CompositorAction::Window(..)`).
//!
//! What each one does is in `workspace::window_keys` (the windows) and
//! `wayland_headless::window_keys` (when they may run, and what the keyboard sees).
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **Hyprland** (BSD-3-Clause): `Super+arrows` moves the focus in its example configuration;
//!   moving a window with the same keys and one more modifier is what its users bind.
//!   Its `rotatesplit` and `preselect` (`DwindleAlgorithm.cpp`, read 2027-01-02) are `Turn` and
//!   `NextOn`. There nothing shows the chosen side; here an outline does.
//! - **Awesome** (`awesomerc.lua`; GPL, behavior only): `Mod+Shift+J`/`K` swap with the next
//!   and previous window, `Mod+Ctrl+Return` makes the window the master, `Mod+O` sends it to
//!   the next screen, `Mod+U` goes to the urgent window, `Mod+Tab` to the window before.
//!   Trellis has the same keys, as far as they were free.
//! - **`KWin`** (GPL, behavior only): `Alt+Tab` held goes on through the windows, with `Shift`
//!   backwards; see [`crate::hold_cycle`].
//!
//! [`CompositorAction`]: crate::actions::CompositorAction

use crate::direction::Direction;

/// Something the keyboard does to the focused window, or to which window that is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowAction {
    /// Focus the window on that side; over the edge of the screen, the output there.
    Focus(Direction),
    /// Swap the focused tile with the tile on that side; over the edge of the screen, send the
    /// window to the output there.
    Swap(Direction),
    /// Move a border of the focused tile the way the arrow points, as in Hyprland.
    Resize(Direction),
    /// Every tile of its row or column the same size; once they are, the master area as the
    /// settings have it.
    EvenOut,
    /// Turn the focused tile and the one beside it by a quarter, where the layout is a tree.
    Turn,
    /// Choose the side of the focused tile on which the next window opens; the same again takes
    /// it back. Where the layout is a tree.
    NextOn(Direction),
    /// Swap the focused tile with the next one in the tiling order, around the end.
    SwapNext,
    /// Swap the focused tile with the previous one in the tiling order, around the start.
    SwapPrev,
    /// Make the focused tile the first one (the master); on the first one, bring up the second.
    Promote,
    /// Send the focused window to the next output, around the last one.
    SendToNextOutput,
    /// Go to the window used before; while the modifier stays down, on through the windows,
    /// most recently used first (`backward`: the other way round). See [`crate::hold_cycle`].
    Switch {
        /// Toward the least recently used window first.
        backward: bool,
    },
    /// View the tags that were viewed before on this output.
    ViewLastTags,
    /// Go to a window that asks for attention, wherever it is.
    FocusUrgent,
    /// Make the focused window a group that new windows join as tabs, or take its group apart.
    ToggleGroup,
    /// Take the focused window out of its group on that side, or into the tile there.
    Group(Direction),
    /// Show the next tab of the group, around the end.
    NextTab,
    /// Show the previous tab of the group, around the start.
    PrevTab,
}

impl WindowAction {
    /// Whether the user chooses a window with this (see
    /// [`crate::actions::CompositorAction::moves_focus`]).
    #[must_use]
    pub const fn moves_focus(&self) -> bool {
        matches!(
            self,
            Self::Focus(_) | Self::Switch { .. } | Self::ViewLastTags | Self::FocusUrgent
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{
        CompositorAction, EvdevKeyTracker, KeyModifiers, KeySymbol, resolve_keybind,
    };
    use crate::key_table::{KeyTable, Keys};

    /// Every set of modifiers.
    fn all_mods() -> Vec<KeyModifiers> {
        let mut all = Vec::new();
        for bits in 0_u8..16 {
            let mut mods = KeyModifiers::NONE;
            if bits & 1 != 0 {
                mods = mods.with_super();
            }
            if bits & 2 != 0 {
                mods = mods.with_shift();
            }
            if bits & 4 != 0 {
                mods = mods.with_ctrl();
            }
            if bits & 8 != 0 {
                mods = mods.with_alt();
            }
            all.push(mods);
        }
        all
    }

    #[test]
    fn the_keys_trellis_does_not_use_stay_free_for_programs() {
        // Without Super no arrow or Tab chord is taken: Alt+Tab, Ctrl+Tab, Shift+arrows and the
        // plain keys reach the focused program. With Super and Alt only the arrows alone are.
        for key in [
            KeySymbol::Tab,
            KeySymbol::Left,
            KeySymbol::Right,
            KeySymbol::Up,
            KeySymbol::Down,
        ] {
            for mods in all_mods() {
                let arrows = KeyModifiers::SUPER.with_alt();
                if !mods.super_key() || (mods.alt() && (mods != arrows || key == KeySymbol::Tab)) {
                    assert_eq!(resolve_keybind(mods, key), None, "{mods:?}+{key:?}");
                }
            }
        }
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_CTRL, KeySymbol::Left),
            Some(CompositorAction::Window(WindowAction::Resize(
                Direction::Left
            )))
        );
    }

    #[test]
    fn the_new_keys_come_from_the_keyboard_by_their_evdev_codes() {
        for (code, key) in [
            (15, KeySymbol::Tab),
            (103, KeySymbol::Up),
            (105, KeySymbol::Left),
            (106, KeySymbol::Right),
            (108, KeySymbol::Down),
            (104, KeySymbol::PageUp),
            (109, KeySymbol::PageDown),
        ] {
            assert_eq!(crate::actions::evdev_to_key_symbol(code), Some(key));
            // LeftSuper (125) held.
            let mut tracker = EvdevKeyTracker::default();
            let _ = tracker.handle_evdev(125, true);
            let chord = tracker.handle_evdev(code, true);
            assert_eq!(chord, Some((KeyModifiers::SUPER, key)));
            assert!(matches!(
                chord.and_then(|(mods, key)| resolve_keybind(mods, key)),
                Some(CompositorAction::Window(_))
            ));
            // A release is never a chord.
            assert_eq!(tracker.handle_evdev(code, false), None);
        }
        // The neighbours of the new codes are still unknown keys.
        for code in [14, 102, 107, 110] {
            assert_eq!(crate::actions::evdev_to_key_symbol(code), None, "{code}");
        }
    }

    #[test]
    fn choosing_a_window_counts_as_moving_the_focus_and_moving_one_does_not() {
        let mut actions: Vec<WindowAction> = Vec::new();
        for shortcut in KeyTable::built_in().shortcuts() {
            match &shortcut.keys {
                Keys::One(_, CompositorAction::Window(action)) => actions.push(*action),
                Keys::Arrows(action) => {
                    actions.extend([Direction::Left, Direction::Down].map(action));
                }
                _ => {}
            }
        }
        assert!(actions.len() >= 12, "{actions:?}");
        for action in actions {
            let chooses = matches!(
                action,
                WindowAction::Focus(_)
                    | WindowAction::Switch { .. }
                    | WindowAction::ViewLastTags
                    | WindowAction::FocusUrgent
            );
            assert_eq!(action.moves_focus(), chooses, "{action:?}");
            assert_eq!(CompositorAction::Window(action).moves_focus(), chooses);
        }
    }
}
