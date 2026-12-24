//! Wayland side of [`crate::screen_power`]: feeds it the lock state, stay-awake level and
//! input, and keeps waking input away from clients. The rules and research live there.

use std::time::{Duration, Instant};

use smithay::backend::input::{ButtonState, KeyState};
use tracing::{info, warn};

use super::{HeadlessWaylandServer, HeadlessWaylandState};
use crate::screen_power::{ScreenPowerPolicy, SessionFacts, lock_due};

impl HeadlessWaylandState {
    /// Whether the displays should be powered off right now.
    #[must_use]
    pub const fn screens_dark(&self) -> bool {
        self.screen.is_dark()
    }

    /// How long the displays have gone unused, as [`ScreenPowerPolicy`] judges it: zero while
    /// an app inhibitor keeps them on, otherwise since the last input, wake, stay-awake change
    /// or end of an app inhibitor.
    #[must_use]
    pub fn idle_for_screen_power(&self) -> Duration {
        if self.stay_awake_status().client_inhibitor_active {
            Duration::ZERO
        } else {
            self.screen
                .idle_for(self.idle_tracker.last_input_activity, Instant::now())
        }
    }

    /// Turns the displays off now, until input wakes them (`trellis-awake blank`).
    pub fn blank_screens(&mut self) {
        if self.screen.blank(Instant::now()) {
            info!("displays going dark on request");
        } else {
            info!("ignoring a blank request: this backend cannot power displays off");
        }
    }

    /// Lights the displays and restarts their idle countdown: on input, on unlock, and when the
    /// DRM backend regains the seat or resumes from sleep. If the session must lock first, they
    /// light up when it has (see [`crate::screen_power`]).
    pub fn wake_screens(&mut self) {
        let lock_due = lock_due(self.session_locked, self.stay_awake.level());
        if self.screen.wake(lock_due, Instant::now()) {
            self.surface_dirty = true;
        }
    }

    /// Lights the displays because the session was just unlocked.
    pub(super) fn light_unlocked_screens(&mut self) {
        if self.screen.unlocked(Instant::now()) {
            self.surface_dirty = true;
        }
    }

    /// Whether the screen is dark and the session is about to lock, but has not yet.
    #[must_use]
    pub const fn awaits_lock(&self) -> bool {
        self.screen.awaits_lock()
    }

    /// The keyboard and pointer went to another VT: releases of swallowed presses will never
    /// arrive.
    pub fn forget_swallowed_input(&mut self) {
        self.screen.forget_swallowed();
    }

    /// Applies the policy; returns `true` when the session must be locked because the screen is
    /// dark and stay-awake is off.
    pub(super) fn tick_screen_power(&mut self) -> bool {
        let policy = ScreenPowerPolicy::from_config(&self.core.config().privacy);
        let session = SessionFacts {
            locked: self.session_locked,
            lock_pending: self.idle_tracker.lock_triggered,
            level: self.stay_awake.level(),
            last_input: self.idle_tracker.last_input_activity,
        };
        let was_dark = self.screens_dark();
        let lock = self.screen.tick(policy, session, Instant::now());
        if was_dark && !self.screens_dark() {
            self.surface_dirty = true;
            if lock_due(session.locked, session.level) {
                warn!("the locker did not lock in time; lighting the unlocked desktop");
            }
        }
        if lock {
            info!("locking the session: the screen is dark and stay-awake is off");
            self.idle_tracker.lock_triggered = true;
            self.idle_lock_requests = self.idle_lock_requests.saturating_add(1);
        }
        lock
    }

    /// Handles a key before any chord sees it: `true` means it only woke a dark screen (or is
    /// the release of such a key) and must go no further. Backends call this first; the
    /// modifier tracker for chords must still be updated.
    pub fn swallow_waking_key(&mut self, xkb_keycode: u32, state: KeyState) -> bool {
        let pressed = state == KeyState::Pressed;
        let swallowed = self.screen.swallow_key(xkb_keycode, pressed);
        if swallowed && pressed {
            self.notify_input_activity();
        }
        swallowed
    }

    /// Records a key bound for a client as activity; `true` if the client must not see it. A
    /// release never wakes a dark screen.
    pub(super) fn key_wakes_or_is_swallowed(&mut self, xkb_keycode: u32, state: KeyState) -> bool {
        let pressed = state == KeyState::Pressed;
        let swallowed = self.screen.swallow_client_key(xkb_keycode, pressed);
        if pressed || !self.screens_dark() {
            self.notify_input_activity();
        }
        swallowed
    }

    /// As [`Self::key_wakes_or_is_swallowed`], for a pointer button.
    pub(super) fn button_wakes_or_is_swallowed(&mut self, button: u32, state: ButtonState) -> bool {
        let pressed = state == ButtonState::Pressed;
        let swallowed = self.screen.swallow_button(button, pressed, Instant::now());
        if pressed || !self.screens_dark() {
            self.notify_input_activity();
        }
        swallowed
    }

    /// Records pointer motion as activity, except the tail of the movement that asked for
    /// `blank`.
    pub(super) fn note_pointer_motion(&mut self) {
        if !self.screen.ignores_motion(Instant::now()) {
            self.notify_input_activity();
        }
    }
}

impl HeadlessWaylandServer {
    /// Lets the displays go dark by policy and by `trellis-awake blank`. Only for backends that
    /// act on [`HeadlessWaylandState::screens_dark`] (`--drm`, and tests): elsewhere the screen
    /// would stay lit while its first key press was swallowed.
    pub const fn enable_screen_power(&mut self) {
        self.state.screen.enable();
    }
}
