//! When the window keys ([`crate::window_keys`]) may run, and what the keyboard sees of them.
//!
//! - **Lock screen.** No shortcut runs while the session is locked (`simulate_key`), and the
//!   lock lets go of every held key, which ends a `Super+Tab` cycle.
//! - **Exclusive layer surfaces** (the launcher, the power menu). While one has the keyboard
//!   the window keys do nothing: the focus must not move unseen below a menu.
//! - **Menus.** When a window key moves the focus, open `xdg_popup`s are closed
//!   (`popup_done`), as a click outside them does and as sway does when its focus moves.
//! - **Privacy Blackout.** The screen stays the user's, so the keys work; they tell the AI
//!   nothing and change nothing of the blackout.
//! - **The chat panel** gives the keyboard back when a window is chosen, as with the older
//!   focus keys (`CompositorAction::moves_focus`).
//!
//! # `Super+Tab`, held
//! The first tap starts a cycle in the core ([`crate::CompositorCore::switch_window`]) and
//! notes which modifier is down, as the keyboard state has it: the logo key, or `Alt` in a
//! nested session. After every key event that state is looked at again; when that modifier is
//! up the cycle ends where it is. `Shift` going up or down changes nothing. `Escape` goes back
//! to the window from before. A tap that comes with no such modifier down (a caller without a
//! keyboard) is a tap and a release in one.
//!
//! The lock and a switch to another virtual terminal release all held keys through the same
//! path, so a release the compositor never sees still ends the cycle. A reload starts with no
//! cycle.
//!
//! # The pointer comes along (`tiling.warp_pointer`, off by default)
//! When a key picked another window, the pointer moves to the middle of it, unless it is over
//! that window already. A program that holds the pointer keeps it. As `mouse_warping container`
//! in sway (`cursor_warp_to_container`; no code copied).
//!
//! # Releases match presses
//! A key whose press ran a shortcut never reached a client, so its release must not either
//! ([`ChordKeys`]). Keys that are no shortcut go to the focused client untouched, press and
//! release.

use smithay::backend::input::KeyState;

use super::{HeadlessWaylandServer, HeadlessWaylandState, contains};
use crate::actions::{ActionOutcome, CompositorAction, KeyModifiers, KeySymbol};
use crate::wayland_headless::HeadlessError;
use crate::window_keys::WindowAction;

/// The most keys remembered at once; more than a hand can hold.
const MAX_TAKEN: usize = 32;

/// The keys whose last press ran a shortcut instead of going to a client.
#[derive(Debug, Default)]
pub(super) struct ChordKeys {
    taken: Vec<u32>,
}

impl ChordKeys {
    /// The press of `xkb_keycode` ran a shortcut.
    fn took(&mut self, xkb_keycode: u32) {
        if self.taken.contains(&xkb_keycode) {
            return;
        }
        if self.taken.len() >= MAX_TAKEN {
            self.taken.remove(0);
        }
        self.taken.push(xkb_keycode);
    }

    /// A key event is on its way to a client: `true` if it is the release of a press the
    /// client never saw. A press that does go to the client makes its release go there too,
    /// whatever was noted before (the release of a shortcut can be lost, on another virtual
    /// terminal for one).
    fn keeps_back(&mut self, xkb_keycode: u32, pressed: bool) -> bool {
        let before = self.taken.len();
        self.taken.retain(|&code| code != xkb_keycode);
        !pressed && self.taken.len() != before
    }
}

/// The modifier that keeps a `Super+Tab` cycle going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldBy {
    /// The logo (`Super`) key.
    Logo,
    /// `Alt`, which stands for `Super` in a nested session.
    Alt,
}

/// What the Wayland side remembers for the window keys.
#[derive(Debug, Default)]
pub(super) struct WindowKeyState {
    chord_keys: ChordKeys,
    held_by: Option<HeldBy>,
}

impl HeadlessWaylandState {
    /// The modifier that is down and can hold a cycle, as the keyboard state has it.
    fn holding_modifier(&self) -> Option<HeldBy> {
        let mods = self.keyboard.modifier_state();
        if mods.logo {
            Some(HeldBy::Logo)
        } else if mods.alt {
            Some(HeldBy::Alt)
        } else {
            None
        }
    }

    /// Whether the modifier that held the cycle open is still down.
    fn still_held(&self) -> bool {
        let mods = self.keyboard.modifier_state();
        match self.window_keys.held_by {
            Some(HeldBy::Logo) => mods.logo,
            Some(HeldBy::Alt) => mods.alt,
            None => false,
        }
    }

    /// Carries out a window key if it may run now; see the module docs.
    pub(super) fn run_window_action(&mut self, action: WindowAction) -> ActionOutcome {
        if self.exclusive_keyboard_layer().is_some() {
            return ActionOutcome::NoOp;
        }
        let before = self.core.focused_window_id();
        let tap = matches!(action, WindowAction::Switch { .. });
        if tap && !self.core.is_switching_windows() {
            self.window_keys.held_by = self.holding_modifier();
        }
        let outcome = self.core.execute_action(CompositorAction::Window(action));
        if tap && !self.still_held() {
            self.end_window_switch(true);
        }
        if self.core.focused_window_id() != before {
            self.dismiss_all_popups();
        }
        outcome
    }

    /// A key has picked a window; see the module docs.
    pub(super) fn bring_pointer_to_focus(&mut self) {
        if !self.core.config().tiling.warp_pointer {
            return;
        }
        let focused = self.core.focused_window_id();
        let Some(rect) = focused
            .and_then(|id| self.core.spot(id))
            .map(|w| w.geometry)
        else {
            return;
        };
        let (x, y) = self.pointer_pos;
        if contains(rect, x, y) {
            return;
        }
        let middle = (
            f64::from(rect.x) + f64::from(rect.width) / 2.0,
            f64::from(rect.y) + f64::from(rect.height) / 2.0,
        );
        if let Some(to) = self.constrain(middle) {
            self.pointer_pos = to;
            self.redraw_hints.cursor = true;
            self.send_pointer_position(None);
        }
    }

    /// Ends the `Super+Tab` cycle, keeping the window reached or going back to the first.
    fn end_window_switch(&mut self, keep: bool) -> bool {
        self.window_keys.held_by = None;
        self.core.end_window_switch(keep)
    }

    /// A key event has been handled: ends the `Super+Tab` cycle if the modifier that held it
    /// open is up now.
    pub(super) fn window_switch_follows_keys(&mut self) {
        if self.core.is_switching_windows() && !self.still_held() {
            let _ = self.end_window_switch(true);
        }
    }

    /// `Escape` during a `Super+Tab` cycle: back to the window from before. `true` if `key`
    /// was that, and so is used up.
    pub(super) fn window_switch_gives_up(&mut self, key: KeySymbol) -> bool {
        if key != KeySymbol::Escape || !self.core.is_switching_windows() {
            return false;
        }
        if self.end_window_switch(false) {
            self.dismiss_all_popups();
            self.after_core_change();
        }
        true
    }

    /// The windows of the `Super+Tab` cycle going on, most recently used first as they were
    /// when it started, and the one reached; `None` when no cycle is going on. For a window
    /// list on screen, which Trellis does not draw yet.
    #[must_use]
    pub fn window_switch(&self) -> Option<(Vec<u64>, Option<u64>)> {
        let (order, at) = self.core.window_switch_list()?;
        Some((order.to_vec(), at))
    }

    /// See [`ChordKeys::keeps_back`].
    pub(super) fn keeps_back_key(&mut self, xkb_keycode: u32, state: KeyState) -> bool {
        self.window_keys
            .chord_keys
            .keeps_back(xkb_keycode, state == KeyState::Pressed)
    }
}

impl HeadlessWaylandServer {
    /// A key of the keyboard went down as chord `mods + key`: [`Self::simulate_key`], which
    /// also remembers `xkb_keycode` if the chord ran a shortcut, so that
    /// [`Self::forward_key_event`] keeps its release from the clients. Backends with a real
    /// keyboard call this; when it returns `None` the key belongs to the focused client.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland client events fails.
    pub fn key_chord(
        &mut self,
        mods: KeyModifiers,
        key: KeySymbol,
        xkb_keycode: u32,
    ) -> Result<Option<ActionOutcome>, HeadlessError> {
        let outcome = self.simulate_key(mods, key)?;
        if outcome.is_some() {
            self.state.window_keys.chord_keys.took(xkb_keycode);
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_of_a_shortcut_is_kept_back_once() {
        let mut keys = ChordKeys::default();
        assert!(!keys.keeps_back(23, false));
        keys.took(23);
        keys.took(23);
        assert!(keys.keeps_back(23, false));
        assert!(!keys.keeps_back(23, false));
        // Other keys are not concerned.
        keys.took(23);
        assert!(!keys.keeps_back(24, true));
        assert!(!keys.keeps_back(24, false));
        assert!(keys.keeps_back(23, false));
    }

    #[test]
    fn a_press_that_reaches_the_client_brings_its_release_along() {
        let mut keys = ChordKeys::default();
        // The release of the shortcut was lost; the key is typed later.
        keys.took(44);
        assert!(!keys.keeps_back(44, true));
        assert!(!keys.keeps_back(44, false));
    }

    #[test]
    fn the_memory_is_bounded_and_forgets_the_oldest() {
        let mut keys = ChordKeys::default();
        for code in 0..=u32::try_from(MAX_TAKEN).unwrap_or(u32::MAX) {
            keys.took(code);
        }
        assert_eq!(keys.taken.len(), MAX_TAKEN);
        assert!(!keys.keeps_back(0, false));
        assert!(keys.keeps_back(1, false));
        assert!(keys.keeps_back(u32::try_from(MAX_TAKEN).unwrap_or(0), false));
    }
}
