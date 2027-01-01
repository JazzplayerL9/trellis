//! DPMS for `--drm`: makes the displays match [`crate::screen_power`], and keeps a dark or
//! frozen screen from outliving the moment input should have brought it back.
//!
//! `DrmSurface::clear` turns a CRTC off; the next queued frame turns it back on (smithay 0.7
//! `backend::drm::surface`). That frame can fail (the kernel still busy after a resume) or its
//! page-flip event can get lost, and then nothing would draw again. So a failed frame is retried
//! every second ([`DrmRuntime::recover_displays`]), and so is an output whose flip has not
//! completed for [`STUCK_FLIP_SECS`].

use std::time::Duration;

use smithay::backend::input::{InputEvent, KeyState, Switch, SwitchState, SwitchToggleEvent};
use smithay::backend::libinput::LibinputInputBackend;
use smithay::reexports::rustix::time::{ClockId, clock_gettime};
use tracing::{info, warn};

use super::{ActiveDrmOutput, DrmRuntime};
use crate::screen_power::SuspendWatch;

/// Whole seconds without a completed page flip before an output counts as stuck. A mode set on
/// a slow external display can take well over a second.
const STUCK_FLIP_SECS: u8 = 4;

/// What the backend remembers about the displays' power.
#[derive(Debug, Default)]
pub(super) struct DisplayPower {
    /// The displays are powered off (DPMS); nothing renders until they wake.
    pub(super) off: bool,
    /// The last frame could not be drawn or queued on some output; retried every second.
    pub(super) render_failed: bool,
    suspend_watch: SuspendWatch,
}

impl ActiveDrmOutput {
    /// Forgets everything about the previous frame, so the next one does a full mode set if the
    /// kernel says the CRTC is off.
    fn relight(&mut self) {
        // A flip whose event got lost would hold back every later frame.
        if let Err(err) = self.surface.frame_submitted() {
            warn!(output = %self.name, error = %err, "dropping the unfinished frame failed");
        }
        if let Err(err) = self.surface.surface().reset_state() {
            warn!(output = %self.name, error = %err, "resetting the display state failed");
        }
        self.surface.reset_buffers();
        self.repaint.forget();
        self.flip_pending = false;
        self.flip_waits = 0;
        // Whoever had the CRTC meanwhile may have changed its gamma table.
        self.night.lost();
    }
}

impl DrmRuntime {
    /// Powers the displays off or back on to match [`crate::screen_power`]'s decision.
    pub(super) fn apply_screen_power(&mut self) {
        if !self.active {
            return;
        }
        let want_off = self.server.state().screens_dark();
        if want_off == self.power.off {
            return;
        }
        self.power.off = want_off;
        if want_off {
            for out in self.outputs.values_mut() {
                if let Err(err) = out.surface.surface().clear() {
                    warn!(output = %out.name, error = %err, "powering the display off failed");
                }
                // No flip completes on a cleared CRTC.
                out.flip_pending = false;
            }
            info!("displays powered off");
        } else {
            self.relight_displays();
            info!("displays powered on");
        }
    }

    /// Resets every output and draws a fresh frame, which re-enables each CRTC.
    fn relight_displays(&mut self) {
        self.power.render_failed = false;
        for out in self.outputs.values_mut() {
            out.relight();
        }
        self.mark_scene_dirty();
    }

    /// Once a second: retries outputs that should be lit but failed to draw or never finished
    /// their last flip.
    pub(super) fn recover_displays(&mut self) {
        if !self.active || self.power.off {
            return;
        }
        let mut stuck = false;
        for out in self.outputs.values_mut() {
            out.flip_waits = next_flip_waits(out.flip_waits, out.flip_pending);
            if out.flip_waits >= STUCK_FLIP_SECS {
                warn!(output = %out.name, "page flip never completed; resetting the display");
                stuck = true;
            }
        }
        if stuck || self.power.render_failed {
            self.relight_displays();
        }
    }

    /// The seat is ours again after a VT switch. Whatever ran there reprogrammed the CRTCs:
    /// start lit, with a fresh idle countdown (or dark until the session locks, if it must).
    pub(super) fn screens_after_vt_switch(&mut self) {
        self.server.state_mut().forget_swallowed_input();
        self.server.state_mut().wake_screens();
        self.power.off = false;
        self.relight_displays();
        // Before anything renders: the desktop must not flash up ahead of a pending lock.
        self.apply_screen_power();
    }

    /// Lights the screen when the machine wakes from sleep: opening the lid is not input, and
    /// the user should not face a dark screen then.
    pub(super) fn wake_screens_after_suspend(&mut self) {
        let (boot, monotonic) = (
            since_boot(ClockId::Boottime),
            since_boot(ClockId::Monotonic),
        );
        if self.power.suspend_watch.resumed(boot, monotonic) {
            info!("the machine slept; waking the displays");
            self.server.machine_woke(std::time::Instant::now());
            // Not every driver brings the gamma table back from sleep.
            self.night_light_lost();
        }
    }

    /// Input the compositor does not deliver to clients (touch, tablets, gestures, opening the
    /// lid) still counts as activity and wakes the displays.
    pub(super) fn note_other_input(&mut self, event: &InputEvent<LibinputInputBackend>) {
        let wakes = match event {
            InputEvent::SwitchToggle { event } => {
                // Named in full: the libinput type has a `switch` method of its own.
                SwitchToggleEvent::<LibinputInputBackend>::switch(event) == Some(Switch::Lid)
                    && event.state() == SwitchState::Off
            }
            InputEvent::TouchDown { .. }
            | InputEvent::TouchMotion { .. }
            | InputEvent::TabletToolAxis { .. }
            | InputEvent::TabletToolProximity { .. }
            | InputEvent::TabletToolTip { .. }
            | InputEvent::TabletToolButton { .. }
            | InputEvent::GestureSwipeBegin { .. }
            | InputEvent::GestureSwipeUpdate { .. }
            | InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::GestureHoldBegin { .. } => true,
            _ => false,
        };
        if wakes {
            self.server.state_mut().notify_input_activity();
        }
    }

    /// Whether this key only wakes a dark screen, so no chord and no client may see it.
    pub(super) fn swallow_waking_key(&mut self, xkb_keycode: u32, state: KeyState) -> bool {
        let swallowed = self
            .server
            .state_mut()
            .swallow_waking_key(xkb_keycode, state);
        if swallowed {
            // Keep the chord tracker right about modifiers that stay held.
            let evdev = xkb_keycode.saturating_sub(8);
            let _ = self.keys.handle_evdev(evdev, state == KeyState::Pressed);
        }
        swallowed
    }
}

/// A kernel clock's reading, to the second and nanosecond.
fn since_boot(clock: ClockId) -> Duration {
    let now = clock_gettime(clock);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}

/// Seconds an output has been waiting for one flip (the flip event resets the count).
const fn next_flip_waits(waits: u8, flip_pending: bool) -> u8 {
    if flip_pending {
        waits.saturating_add(1)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_waits_count_only_while_one_flip_stays_pending() {
        let mut waits = 0;
        for _ in 1..STUCK_FLIP_SECS {
            waits = next_flip_waits(waits, true);
            assert!(waits < STUCK_FLIP_SECS);
        }
        assert_eq!(next_flip_waits(waits, true), STUCK_FLIP_SECS);
        assert_eq!(next_flip_waits(waits, false), 0);
        assert_eq!(next_flip_waits(u8::MAX, true), u8::MAX);
    }
}
