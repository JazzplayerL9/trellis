//! Hold and tap: telling "the same shortcut again" from "one more step of what I am doing".
//!
//! Some shortcuts walk through a list while their modifiers stay down and start over once
//! they were let go: `Super+Ctrl+D` steps through the views of the desktop while `Super+Ctrl`
//! is held, and a fresh press later goes straight back to the windows. A window switcher on
//! `Super+Tab` needs exactly the same. [`HoldGesture`] is that one piece of memory and nothing
//! else: it never looks at the clock, at Wayland or at what the shortcut does.
//!
//! # Rules
//! - The first tap of a shortcut starts a gesture ([`Tap::First`]). Every further tap of the
//!   same shortcut, while none of its modifiers went up in between, is [`Tap::Further`].
//! - The gesture ends when **any** modifier of the shortcut goes up, whatever else is held.
//!   Ending changes nothing by itself; only the next tap is a first one again.
//! - A tap that arrives while the letter is still down is the keyboard repeating
//!   ([`Tap::Repeat`]) and must do nothing: holding the whole chord is not walking.
//! - A tap of another shortcut starts a gesture of its own.
//! - Whenever key releases may have been missed, a gesture nobody can be sure about counts as
//!   ended. The compositor releases every key itself when the session locks, another terminal
//!   is shown or the window of a nested compositor loses the keyboard, and those releases
//!   arrive here like any other; a caller without that says [`HoldGesture::cancel`]. After a
//!   reload there is a new, idle one.
//! - Something that is not a key (the AI, a menu, a button) never asks here: each such call is
//!   a first tap.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream source read 2026-12-30
//! **`KWin`** (`src/tabbox/tabbox.cpp`: `navigatingThroughWindows`, `areModKeysDepressed`,
//! `modifiersReleased`; GPL, behaviour only): `Alt+Tab` opens the switcher if a modifier of
//! its shortcut is down, each further `Tab` steps, and the choice is taken when the modifiers
//! are no longer held, "even if a non-modifier key is still pressed or the keys are released
//! out of order"; a new `Alt+Tab` afterwards starts at the most recent window again. `KWin`
//! ends when *none* of the shortcut's modifiers is left; here the first one that goes up ends
//! it, which is what was asked for and never keeps a gesture alive on a key held by accident.
//! No code was copied.

use crate::actions::{KeyModifiers, KeySymbol};

/// What a tap of a shortcut is, as [`HoldGesture::tap`] sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    /// A new gesture: the modifiers were let go since the last tap, or there was none.
    First,
    /// One more tap in the gesture that is going on.
    Further,
    /// The letter never went up: the keyboard repeats it. Do nothing.
    Repeat,
}

/// The gesture that is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    mods: KeyModifiers,
    key: KeySymbol,
    /// The letter is down, as far as is known.
    key_down: bool,
}

/// Remembers whether the modifiers of the last tapped shortcut are still held. See the module
/// docs. One of these serves every such shortcut: only one can be held at a time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HoldGesture {
    held: Option<Held>,
}

impl HoldGesture {
    /// The shortcut `mods + key` was pressed. Says what kind of tap that is, and remembers it.
    ///
    /// A shortcut without modifiers cannot be held, so each of its taps is a first one (and a
    /// repeat of it is still a repeat until [`Self::key_up`]).
    pub fn tap(&mut self, mods: KeyModifiers, key: KeySymbol) -> Tap {
        let (kind, key_down) = match self.held {
            Some(held) if held.mods == mods && held.key == key => {
                if held.key_down {
                    (Tap::Repeat, true)
                } else if mods == KeyModifiers::NONE {
                    (Tap::First, true)
                } else {
                    (Tap::Further, true)
                }
            }
            _ => (Tap::First, true),
        };
        self.held = Some(Held {
            mods,
            key,
            key_down,
        });
        kind
    }

    /// The key `key` went up. The gesture goes on; its next press is a tap and not a repeat.
    pub fn key_up(&mut self, key: KeySymbol) {
        if let Some(held) = &mut self.held
            && held.key == key
        {
            held.key_down = false;
            if held.mods == KeyModifiers::NONE {
                self.held = None;
            }
        }
    }

    /// The modifiers in `which` went up (usually one). The gesture ends if its shortcut has any
    /// of them.
    pub fn modifier_up(&mut self, which: KeyModifiers) {
        if self.held.is_some_and(|held| held.mods.intersects(which)) {
            self.held = None;
        }
    }

    /// Releases may have been missed: whatever was going on counts as ended.
    pub const fn cancel(&mut self) {
        self.held = None;
    }

    /// Whether a gesture is going on: a shortcut was tapped and its modifiers are still held.
    #[must_use]
    pub const fn is_held(&self) -> bool {
        self.held.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: KeySymbol = KeySymbol::Letter('d');
    const SC: KeyModifiers = KeyModifiers::SUPER_CTRL;
    const SUPER: KeyModifiers = KeyModifiers::SUPER;
    const CTRL: KeyModifiers = KeyModifiers::NONE.with_ctrl();
    const SHIFT: KeyModifiers = KeyModifiers::NONE.with_shift();
    const ALT: KeyModifiers = KeyModifiers::NONE.with_alt();

    #[test]
    fn taps_while_the_modifiers_are_held_go_on_and_a_tap_after_letting_go_starts_over() {
        let mut hold = HoldGesture::default();
        assert!(!hold.is_held());
        assert_eq!(hold.tap(SC, D), Tap::First);
        assert!(hold.is_held());
        for _ in 0..3 {
            hold.key_up(D);
            assert!(hold.is_held(), "letting go of the letter ends nothing");
            assert_eq!(hold.tap(SC, D), Tap::Further);
        }
        hold.key_up(D);
        hold.modifier_up(CTRL);
        assert!(!hold.is_held());
        assert_eq!(hold.tap(SC, D), Tap::First);
    }

    #[test]
    fn any_one_modifier_of_the_shortcut_ends_it_in_any_order_and_no_other_does() {
        for up in [SUPER, CTRL, SC] {
            // The letter up first, and the letter still down.
            for letter_first in [true, false] {
                let mut hold = HoldGesture::default();
                let _ = hold.tap(SC, D);
                if letter_first {
                    hold.key_up(D);
                }
                hold.modifier_up(up);
                assert!(!hold.is_held(), "{up:?}");
                hold.key_up(D);
                assert_eq!(hold.tap(SC, D), Tap::First, "{up:?}");
            }
        }
        let mut hold = HoldGesture::default();
        let _ = hold.tap(SC, D);
        hold.key_up(D);
        for other in [SHIFT, ALT, KeyModifiers::NONE] {
            hold.modifier_up(other);
            assert!(hold.is_held(), "{other:?} is not part of the shortcut");
        }
        hold.key_up(KeySymbol::Letter('x'));
        assert_eq!(hold.tap(SC, D), Tap::Further);
    }

    #[test]
    fn a_held_letter_repeats_and_never_steps() {
        let mut hold = HoldGesture::default();
        assert_eq!(hold.tap(SC, D), Tap::First);
        for _ in 0..5 {
            assert_eq!(hold.tap(SC, D), Tap::Repeat);
        }
        hold.key_up(D);
        assert_eq!(hold.tap(SC, D), Tap::Further);
        assert_eq!(hold.tap(SC, D), Tap::Repeat);
        // Another key going up in between is not the letter.
        hold.key_up(KeySymbol::Space);
        assert_eq!(hold.tap(SC, D), Tap::Repeat);
    }

    #[test]
    fn another_shortcut_is_a_gesture_of_its_own() {
        let mut hold = HoldGesture::default();
        let _ = hold.tap(SC, D);
        hold.key_up(D);
        assert_eq!(hold.tap(SC, KeySymbol::Letter('a')), Tap::First);
        hold.key_up(KeySymbol::Letter('a'));
        // Back on the first one with the modifiers never let go: it was interrupted.
        assert_eq!(hold.tap(SC, D), Tap::First);
        hold.key_up(D);
        assert_eq!(hold.tap(KeyModifiers::SUPER_CTRL_SHIFT, D), Tap::First);
        hold.key_up(D);
        assert_eq!(hold.tap(KeyModifiers::SUPER_CTRL_SHIFT, D), Tap::Further);
    }

    #[test]
    fn a_cancelled_gesture_is_over_whatever_is_still_down() {
        let mut hold = HoldGesture::default();
        let _ = hold.tap(SC, D);
        hold.cancel();
        assert!(!hold.is_held());
        // The letter's release was never seen either.
        assert_eq!(hold.tap(SC, D), Tap::First);
        hold.cancel();
        hold.cancel();
        hold.modifier_up(SC);
        hold.key_up(D);
        assert_eq!(hold.tap(SC, D), Tap::First);
    }

    #[test]
    fn a_shortcut_without_modifiers_cannot_be_held() {
        let mut hold = HoldGesture::default();
        assert_eq!(hold.tap(KeyModifiers::NONE, D), Tap::First);
        assert_eq!(hold.tap(KeyModifiers::NONE, D), Tap::Repeat);
        hold.key_up(D);
        assert!(!hold.is_held());
        assert_eq!(hold.tap(KeyModifiers::NONE, D), Tap::First);
    }
}
