//! The keys that choose and move windows: what they are called as actions, and which chords
//! they have.
//!
//! One table, [`WINDOW_KEYS`], says it all; [`resolve_window_key`] reads it, the README lists
//! it, and tests hold the three together. The actions are ordinary [`CompositorAction`]s
//! (`CompositorAction::Window(..)`), so a later key-binding setting can give them other keys.
//! They are consulted only for chords that have no other meaning, so none of them can take a
//! key away from an older binding.
//!
//! What each one does is in `workspace::window_keys` (the windows) and
//! `wayland_headless::window_keys` (when they may run, and what the keyboard sees).
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **Hyprland** (BSD-3-Clause): `Super+arrows` moves the focus in its example configuration;
//!   moving a window with the same keys and one more modifier is what its users bind.
//! - **Awesome** (`awesomerc.lua`; GPL, behavior only): `Mod+Shift+J`/`K` swap with the next
//!   and previous window, `Mod+Ctrl+Return` makes the window the master, `Mod+O` sends it to
//!   the next screen, `Mod+U` goes to the urgent window, `Mod+Tab` to the window before.
//!   Trellis has the same keys, as far as they were free.
//! - **`KWin`** (GPL, behavior only): `Alt+Tab` held goes on through the windows, with `Shift`
//!   backwards; see [`crate::hold_cycle`].
//!
//! [`CompositorAction`]: crate::actions::CompositorAction

use crate::actions::{KeyModifiers, KeySymbol};
use crate::direction::Direction;

/// Something the keyboard does to the focused window, or to which window that is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowAction {
    /// Focus the window on that side; over the edge of the screen, the output there.
    Focus(Direction),
    /// Swap the focused tile with the tile on that side; over the edge of the screen, send the
    /// window to the output there.
    Swap(Direction),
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

/// One line of [`WINDOW_KEYS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowKey {
    /// The chord as the documentation writes it.
    pub chord: &'static str,
    /// Its modifiers, exactly.
    pub mods: KeyModifiers,
    /// Its key.
    pub key: KeySymbol,
    /// What it does.
    pub action: WindowAction,
}

const fn line(
    chord: &'static str,
    mods: KeyModifiers,
    key: KeySymbol,
    action: WindowAction,
) -> WindowKey {
    WindowKey {
        chord,
        mods,
        key,
        action,
    }
}

/// Every window key.
pub const WINDOW_KEYS: [WindowKey; 16] = {
    use Direction::{Down, Left, Right, Up};
    use WindowAction as A;
    const S: KeyModifiers = KeyModifiers::SUPER;
    const SS: KeyModifiers = KeyModifiers::SUPER_SHIFT;
    const SC: KeyModifiers = KeyModifiers::SUPER_CTRL;
    [
        line("Super+Left", S, KeySymbol::Left, A::Focus(Left)),
        line("Super+Right", S, KeySymbol::Right, A::Focus(Right)),
        line("Super+Up", S, KeySymbol::Up, A::Focus(Up)),
        line("Super+Down", S, KeySymbol::Down, A::Focus(Down)),
        line("Super+Shift+Left", SS, KeySymbol::Left, A::Swap(Left)),
        line("Super+Shift+Right", SS, KeySymbol::Right, A::Swap(Right)),
        line("Super+Shift+Up", SS, KeySymbol::Up, A::Swap(Up)),
        line("Super+Shift+Down", SS, KeySymbol::Down, A::Swap(Down)),
        line("Super+Shift+J", SS, KeySymbol::Letter('j'), A::SwapNext),
        line("Super+Shift+K", SS, KeySymbol::Letter('k'), A::SwapPrev),
        line("Super+Ctrl+Enter", SC, KeySymbol::Return, A::Promote),
        line("Super+O", S, KeySymbol::Letter('o'), A::SendToNextOutput),
        line(
            "Super+Tab",
            S,
            KeySymbol::Tab,
            A::Switch { backward: false },
        ),
        line(
            "Super+Shift+Tab",
            SS,
            KeySymbol::Tab,
            A::Switch { backward: true },
        ),
        line("Super+Ctrl+Tab", SC, KeySymbol::Tab, A::ViewLastTags),
        line("Super+U", S, KeySymbol::Letter('u'), A::FocusUrgent),
    ]
};

/// The window action of chord `mods + key`, if it is one of [`WINDOW_KEYS`]. Letters count in
/// either case.
#[must_use]
pub fn resolve_window_key(mods: KeyModifiers, key: KeySymbol) -> Option<WindowAction> {
    let key = match key {
        KeySymbol::Letter(letter) => KeySymbol::Letter(letter.to_ascii_lowercase()),
        other => other,
    };
    WINDOW_KEYS
        .iter()
        .find(|line| line.mods == mods && line.key == key)
        .map(|line| line.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{CompositorAction, EvdevKeyTracker, resolve_keybind};

    /// Every key the key table knows.
    fn all_keys() -> Vec<KeySymbol> {
        let mut keys: Vec<KeySymbol> = ('a'..='z').map(KeySymbol::Letter).collect();
        keys.extend(('A'..='Z').map(KeySymbol::Letter));
        keys.extend((0..=10).map(KeySymbol::Digit));
        keys.extend([
            KeySymbol::Space,
            KeySymbol::Return,
            KeySymbol::Escape,
            KeySymbol::Tab,
            KeySymbol::Left,
            KeySymbol::Right,
            KeySymbol::Up,
            KeySymbol::Down,
        ]);
        keys
    }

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
    fn every_window_key_reaches_its_action_and_nothing_else_does() {
        for line in WINDOW_KEYS {
            assert_eq!(
                resolve_keybind(line.mods, line.key),
                Some(CompositorAction::Window(line.action)),
                "{}",
                line.chord
            );
        }
        let mut window_chords = 0;
        for mods in all_mods() {
            for key in all_keys() {
                let listed = WINDOW_KEYS.iter().any(|line| {
                    let same_key = match (line.key, key) {
                        (KeySymbol::Letter(a), KeySymbol::Letter(b)) => a == b.to_ascii_lowercase(),
                        (a, b) => a == b,
                    };
                    line.mods == mods && same_key
                });
                let resolved = resolve_keybind(mods, key);
                assert_eq!(
                    matches!(resolved, Some(CompositorAction::Window(_))),
                    listed,
                    "{mods:?}+{key:?} gave {resolved:?}"
                );
                // No older binding hides a window key, and no window key an older binding.
                assert_eq!(
                    resolve_window_key(mods, key).map(CompositorAction::Window),
                    resolved.filter(|action| matches!(action, CompositorAction::Window(_))),
                    "{mods:?}+{key:?}"
                );
                window_chords += usize::from(listed);
            }
        }
        // 12 chords on keys without a case, 4 on letters, which count in both cases.
        assert_eq!(window_chords, 12 + 4 * 2);
    }

    #[test]
    fn no_chord_is_listed_twice_and_the_names_say_what_the_chords_are() -> Result<(), &'static str>
    {
        for (index, line) in WINDOW_KEYS.iter().enumerate() {
            for other in WINDOW_KEYS.iter().skip(index.saturating_add(1)) {
                assert!(
                    (line.mods, line.key) != (other.mods, other.key),
                    "{} and {}",
                    line.chord,
                    other.chord
                );
                assert_ne!(line.chord, other.chord);
                assert_ne!(line.action, other.action);
            }
            let (mods, key) = line.chord.rsplit_once('+').ok_or("no modifiers")?;
            let mods = match mods {
                "Super" => KeyModifiers::SUPER,
                "Super+Shift" => KeyModifiers::SUPER_SHIFT,
                "Super+Ctrl" => KeyModifiers::SUPER_CTRL,
                _ => return Err("unknown modifiers"),
            };
            let key = match key {
                "Left" => KeySymbol::Left,
                "Right" => KeySymbol::Right,
                "Up" => KeySymbol::Up,
                "Down" => KeySymbol::Down,
                "Tab" => KeySymbol::Tab,
                "Enter" => KeySymbol::Return,
                letter => KeySymbol::Letter(
                    letter
                        .chars()
                        .next()
                        .filter(|_| letter.len() == 1)
                        .ok_or("unknown key")?
                        .to_ascii_lowercase(),
                ),
            };
            assert_eq!((mods, key), (line.mods, line.key), "{}", line.chord);
        }
        Ok(())
    }

    #[test]
    fn the_readme_lists_every_window_key() {
        let readme = include_str!("../../../README.md");
        for line in WINDOW_KEYS {
            // Written out, or as the last of a family: `Super+Shift+Left` or `` `Super+Shift` + arrow keys``.
            let (mods, key) = line.chord.rsplit_once('+').unwrap_or(("", line.chord));
            let arrow = matches!(key, "Left" | "Right" | "Up" | "Down");
            let listed = readme.contains(&format!("`{}`", line.chord))
                || (arrow && readme.contains(&format!("`{mods}+←/→/↑/↓`")));
            assert!(listed, "README.md does not list {}", line.chord);
        }
    }

    #[test]
    fn the_keys_trellis_does_not_use_stay_free_for_programs() {
        // Without Super, or with Alt, no arrow or Tab chord is taken: Alt+Tab, Ctrl+Tab,
        // Shift+arrows and the plain keys reach the focused program.
        for key in [
            KeySymbol::Tab,
            KeySymbol::Left,
            KeySymbol::Right,
            KeySymbol::Up,
            KeySymbol::Down,
        ] {
            for mods in all_mods() {
                if !mods.super_key() || mods.alt() {
                    assert_eq!(resolve_keybind(mods, key), None, "{mods:?}+{key:?}");
                }
            }
            // With all three modifiers nothing is bound either.
            assert_eq!(resolve_keybind(KeyModifiers::SUPER_CTRL_SHIFT, key), None);
        }
        assert_eq!(
            resolve_keybind(KeyModifiers::SUPER_CTRL, KeySymbol::Left),
            None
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
        for code in [14, 102, 104, 107, 109] {
            assert_eq!(crate::actions::evdev_to_key_symbol(code), None, "{code}");
        }
    }

    #[test]
    fn choosing_a_window_counts_as_moving_the_focus_and_moving_one_does_not() {
        for line in WINDOW_KEYS {
            let chooses = matches!(
                line.action,
                WindowAction::Focus(_)
                    | WindowAction::Switch { .. }
                    | WindowAction::ViewLastTags
                    | WindowAction::FocusUrgent
            );
            assert_eq!(line.action.moves_focus(), chooses, "{}", line.chord);
            assert_eq!(
                CompositorAction::Window(line.action).moves_focus(),
                chooses,
                "{}",
                line.chord
            );
        }
    }
}
