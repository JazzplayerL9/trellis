//! What a press of the power button means, and why Trellis handles it at all.
//!
//! `systemd-logind` powers the machine off when the button is pressed (`HandlePowerKey=poweroff`
//! is its default). While Trellis runs it holds logind's `handle-power-key` lock
//! ([`crate::power_key_lock`]) and [`PowerButton`] decides instead:
//!
//! | When pressed | What happens |
//! | :--- | :--- |
//! | the screen is dark, or the machine woke up a moment ago | the screen lights up |
//! | the lock screen is shown | the screen goes dark |
//! | the power menu is open | nothing (the menu is asked whether it still answers) |
//! | otherwise | the power menu opens |
//!
//! `[input] power_button_menu = false` turns all of it off: Trellis takes no lock and the key is
//! an ordinary one again.
//!
//! # Design
//! - **How the press arrives.** Like every other key: `libinput` reports `KEY_POWER` from the
//!   button's input device. logind reads the same devices on its own and does not grab them, so
//!   both see each press; only the lock stops logind from acting.
//! - **One press, several devices.** Laptops have more than one device that can report the button
//!   (two ACPI ones and the vendor's button array on the machine this was written for). Whatever
//!   arrives within [`SAME_PRESS`] of the last button event, from any device, is the same press.
//! - **The press that wakes the machine** can be delivered after it is awake. For
//!   [`RESUME_GRACE`] the button only lights the screen.
//! - **Nothing runs by pressing twice.** With the menu open the button does nothing at all; the
//!   menu's first entry is Lock; and closing programs takes a second, separate answer.
//! - **Crashes.** The lock is a file descriptor of the compositor. If that process dies, the
//!   kernel closes it and the button is logind's again.
//! - **Holding the button** for some seconds is handled by the firmware and always powers off.
//!   logind's own long-press action is covered by the same lock.
//!
//! # Research (Rule #5)
//! - **systemd** `logind.conf(5)`, `systemd-inhibit(1)` and `logind-button.c`, `logind-action.c`,
//!   `logind-inhibit.c` (LGPL-2.1-or-later, behaviour only): `KEY_POWER` and `KEY_POWER2` are the
//!   power key; a `handle-power-key` block lock makes logind ignore short and long presses. A
//!   lock taken from a session in the background does not count, so on another virtual terminal
//!   the button does what logind is configured to do.
//! - **KDE `PowerDevil`** (GPL-2.0-or-later, behaviour only; KDE bug 365100 shows its entry in
//!   `systemd-inhibit --list`): holds `handle-power-key` for as long as it runs and acts on the
//!   key itself, instead of asking the user to change `logind.conf`, which would change the
//!   button for every other session and the login screen too.
//!
//! No code was copied from either.

use std::time::{Duration, Instant};

/// Events of the button closer together than this belong to one press.
pub const SAME_PRESS: Duration = Duration::from_millis(500);

/// For this long after the machine woke up, a press only lights the screen.
pub const RESUME_GRACE: Duration = Duration::from_secs(3);

/// Whether this `evdev` key code is the power button (`KEY_POWER`, `KEY_POWER2`), as logind
/// sees it.
#[must_use]
pub const fn is_power_key(evdev_code: u32) -> bool {
    matches!(evdev_code, 116 | 356)
}

/// What the session looks like when the button is pressed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts, each named where it is gathered"
)]
pub struct ButtonFacts {
    /// The displays are off.
    pub dark: bool,
    /// The session is locked.
    pub locked: bool,
    /// The power menu is open or opening.
    pub menu_open: bool,
    /// The machine woke up less than [`RESUME_GRACE`] ago.
    pub just_resumed: bool,
}

/// What to do about a button event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonAction {
    /// Nothing: a release, or the same press again.
    Nothing,
    /// Light the screen.
    Wake,
    /// Turn the screen off.
    Blank,
    /// Only make sure the open menu still answers.
    CheckMenu,
    /// Open the power menu.
    OpenMenu,
}

/// The button, as reported by any number of devices.
#[derive(Debug, Default)]
pub struct PowerButton {
    last_event: Option<Instant>,
}

impl PowerButton {
    /// Decides what one key event of the button means.
    pub fn event(&mut self, pressed: bool, facts: ButtonFacts, now: Instant) -> ButtonAction {
        let same_press = self
            .last_event
            .is_some_and(|last| now.saturating_duration_since(last) < SAME_PRESS);
        self.last_event = Some(now);
        if !pressed || same_press {
            ButtonAction::Nothing
        } else if facts.dark || facts.just_resumed {
            ButtonAction::Wake
        } else if facts.locked {
            ButtonAction::Blank
        } else if facts.menu_open {
            ButtonAction::CheckMenu
        } else {
            ButtonAction::OpenMenu
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIT: ButtonFacts = ButtonFacts {
        dark: false,
        locked: false,
        menu_open: false,
        just_resumed: false,
    };

    fn press(facts: ButtonFacts) -> ButtonAction {
        PowerButton::default().event(true, facts, Instant::now())
    }

    #[test]
    fn a_press_means_what_the_screen_shows() {
        assert_eq!(press(LIT), ButtonAction::OpenMenu);
        let locked = ButtonFacts {
            locked: true,
            ..LIT
        };
        assert_eq!(press(locked), ButtonAction::Blank);
        // Never a menu on the lock screen, whatever else is true.
        for menu_open in [false, true] {
            for dark in [false, true] {
                for just_resumed in [false, true] {
                    let action = press(ButtonFacts {
                        dark,
                        locked: true,
                        menu_open,
                        just_resumed,
                    });
                    assert!(matches!(action, ButtonAction::Wake | ButtonAction::Blank));
                }
            }
        }
        for facts in [
            ButtonFacts { dark: true, ..LIT },
            ButtonFacts {
                just_resumed: true,
                ..LIT
            },
        ] {
            assert_eq!(press(facts), ButtonAction::Wake, "{facts:?}");
        }
        let open = ButtonFacts {
            menu_open: true,
            ..LIT
        };
        assert_eq!(press(open), ButtonAction::CheckMenu);
    }

    #[test]
    fn one_press_reported_by_several_devices_counts_once() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut button = PowerButton::default();
        assert_eq!(button.event(true, LIT, at(0)), ButtonAction::OpenMenu);
        assert_eq!(button.event(true, LIT, at(30)), ButtonAction::Nothing);
        assert_eq!(button.event(false, LIT, at(400)), ButtonAction::Nothing);
        // The other device is slow, but the button was let go a moment ago.
        assert_eq!(button.event(true, LIT, at(850)), ButtonAction::Nothing);
        assert_eq!(button.event(false, LIT, at(860)), ButtonAction::Nothing);
        assert_eq!(button.event(true, LIT, at(1400)), ButtonAction::OpenMenu);
        // Held for long: letting go is no press.
        assert_eq!(button.event(false, LIT, at(4000)), ButtonAction::Nothing);
    }

    #[test]
    fn both_power_keys_are_known_and_play_is_not_one() {
        assert!(is_power_key(116) && is_power_key(356));
        assert!(!is_power_key(164) && !is_power_key(142));
    }
}
