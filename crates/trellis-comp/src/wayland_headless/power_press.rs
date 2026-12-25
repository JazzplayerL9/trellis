//! Carries out what a press of the power button means ([`crate::power_button`]).
//!
//! It lives on the server, not in the `--drm` backend, so that tests can press the button
//! without a real one: the backend only adds what it alone knows (whether the displays are
//! powered off, and when the machine woke up).

use std::time::Instant;

use tracing::info;

use super::HeadlessWaylandServer;
use crate::power_button::{ButtonAction, ButtonFacts, PowerButton, RESUME_GRACE, is_power_key};

/// What the server remembers about the button.
#[derive(Debug, Default)]
pub(super) struct ButtonLink {
    button: PowerButton,
    /// When the machine last woke from sleep.
    resumed_at: Option<Instant>,
}

impl HeadlessWaylandServer {
    /// Whether `evdev_code` is the power button and Trellis handles it. If not, the config
    /// leaves the button to logind, or it is a key like any other.
    #[must_use]
    pub const fn handles_power_key(&self, evdev_code: u32) -> bool {
        is_power_key(evdev_code) && self.state.core.config().input.power_button_menu
    }

    /// The machine woke from sleep at `now`: lights the displays, and for a moment the button
    /// does no more than that.
    pub fn machine_woke(&mut self, now: Instant) {
        self.state.wake_screens();
        self.power_press.resumed_at = Some(now);
    }

    /// Handles one key event of the power button. `displays_off`: the backend has them powered
    /// off, whatever the policy says by now.
    pub fn handle_power_key(&mut self, pressed: bool, displays_off: bool, now: Instant) {
        let facts = ButtonFacts {
            dark: self.state.screens_dark() || displays_off,
            locked: self.state.is_session_locked(),
            menu_open: self.power_menu_open(),
            just_resumed: self
                .power_press
                .resumed_at
                .is_some_and(|at| now.saturating_duration_since(at) < RESUME_GRACE),
        };
        match self.power_press.button.event(pressed, facts, now) {
            ButtonAction::Nothing => {}
            ButtonAction::Wake => self.state.notify_input_activity(),
            ButtonAction::Blank => {
                info!("power button on the lock screen: turning the screen off");
                self.state.blank_screens();
            }
            ButtonAction::CheckMenu | ButtonAction::OpenMenu => {
                self.state.notify_input_activity();
                self.open_power_menu();
            }
        }
    }
}
