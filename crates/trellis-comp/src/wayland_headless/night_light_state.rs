//! The night light on the Wayland frontend's side: ticking [`crate::night_light::NightLight`]
//! with the compositor's clocks, and what a backend asks to set its screens.
//!
//! The controller and the choice of technique are in [`crate::night_light`]; the arithmetic
//! is in [`trellis_proto::night_light`]. Nothing here draws or asks for a frame: with the
//! gamma table a changed temperature is not a changed picture.

use std::path::Path;

use trellis_proto::night_light::{NightCommand, NightMeans, NightMode};

use super::{HeadlessWaylandServer, HeadlessWaylandState};

impl HeadlessWaylandState {
    /// Brings the night light up to now; called on every pump. It uses the time of day of
    /// [`Self::set_wall_clock`] and the steady clock of [`Self::set_motion_clock`], so tests
    /// can run an evening in a moment.
    pub(super) fn tick_night_light(&mut self) {
        let (wall, now) = (self.wall_now(), self.motion_now());
        let unseen = self.screens_dark();
        let _ = self.night_light.tick(self.core.config(), wall, now, unseen);
    }

    /// The colour temperature the screens should be set to now, in kelvin
    /// ([`trellis_proto::night_light::NEUTRAL_KELVIN`]: unchanged).
    #[must_use]
    pub fn night_light_kelvin(&self) -> u16 {
        self.night_light.kelvin()
    }

    /// Whether the temperature is being faded, which needs ticks in quick succession.
    #[must_use]
    pub fn night_light_fading(&self) -> bool {
        self.night_light.fading()
    }

    /// What the night light is doing.
    #[must_use]
    pub const fn night_light_mode(&self) -> NightMode {
        self.night_light.mode()
    }

    /// Carries out a night light command (`Super+Shift+N`, tests). `trellis-night` goes
    /// through the trigger file instead.
    pub fn apply_night_light(&mut self, cmd: NightCommand) {
        let wall = self.wall_now();
        let _ = self.night_light.apply(cmd, wall);
    }
}

impl HeadlessWaylandServer {
    /// Serves `trellis-night` from `runtime_dir/trellis/` and reports `means` as how the
    /// screens are coloured. Backends with a session call this; the mode a reloading
    /// compositor handed over ([`Self::hand_over_night_light`]) is taken up.
    pub fn enable_night_light(&mut self, runtime_dir: &Path, means: NightMeans) {
        let state = &mut self.state;
        state
            .night_light
            .enable_files(runtime_dir, state.core.config());
        state.night_light.set_means(means);
    }

    /// Says how the screens are coloured, once the backend knows.
    pub const fn set_night_light_means(&mut self, means: NightMeans) {
        self.state.night_light.set_means(means);
    }

    /// Leaves the night light's mode to the next compositor, right before a reload exit.
    pub fn hand_over_night_light(&mut self) {
        let state = &mut self.state;
        state.night_light.hand_over(state.core.config());
    }

    /// Ends the night light at logout: removes its status file.
    pub fn end_night_light(&mut self) {
        self.state.night_light.end_session();
    }
}
