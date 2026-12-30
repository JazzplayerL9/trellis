//! Day and night on the compositor's side: the `*_night` colors and the backdrop's fade.
//!
//! The rules are in [`trellis_proto::daylight`]; the backdrop's timeline is in
//! [`crate::look::backdrop`]. This only asks "day or night?" about twice a second, which is also
//! often enough for the fade, and requests a frame when the answer changes what is on screen.
//! No timer or thread of its own: it runs with [`HeadlessWaylandState::tick_look`].

use std::borrow::Cow;

use chrono::{DateTime, TimeDelta, Utc};
use tracing::info;
use trellis_proto::config::ThemeConfig;
use trellis_proto::daylight::{self, Daylight};

use super::HeadlessWaylandState;

/// The last answer, and when it was given.
#[derive(Debug)]
pub(super) struct Light {
    now: Daylight,
    /// `None`: ask again at the next tick.
    asked: Option<DateTime<Utc>>,
    /// Fixed time for tests.
    clock: Option<DateTime<Utc>>,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            now: Daylight::DAY,
            asked: None,
            clock: None,
        }
    }
}

impl HeadlessWaylandState {
    /// Uses `now` as the time of day instead of the real clock (`None`: the real clock again),
    /// so tests can see the sun set.
    pub const fn set_wall_clock(&mut self, now: Option<DateTime<Utc>>) {
        self.light.clock = now;
        self.light.asked = None;
        self.night_light.look_again();
    }

    /// The configured theme with the night's colors if it is night.
    #[must_use]
    pub fn shown_theme(&self) -> Cow<'_, ThemeConfig> {
        self.core.config().theme.under(self.light.now)
    }

    /// The time of day: the real clock, or the one a test has set.
    pub(super) fn wall_now(&self) -> DateTime<Utc> {
        self.light.clock.unwrap_or_else(Utc::now)
    }

    /// Forgets the last answer, because the config has changed.
    pub(super) const fn ask_for_light(&mut self) {
        self.light.asked = None;
    }

    /// Day or night, for the backdrop's first picture.
    pub(super) const fn light(&self) -> Daylight {
        self.light.now
    }

    pub(super) fn tick_daylight(&mut self) {
        let now = self.wall_now();
        let due = self
            .light
            .asked
            .is_none_or(|at| (now - at).abs() >= TimeDelta::milliseconds(500));
        if !due && !self.backdrop.is_working() {
            return;
        }
        let theme = &self.core.config().theme;
        if due {
            let light = if theme.follows_daylight() {
                daylight::at(&theme.daylight, now)
            } else {
                Daylight::DAY
            };
            if light.is_night() != self.light.now.is_night() {
                let by = daylight::schedule(&theme.daylight);
                info!(night = light.is_night(), ?by, "day and night changed");
            }
            self.surface_dirty |= light.night_colors() != self.light.now.night_colors();
            self.light.now = light;
            self.light.asked = Some(now);
        }
        // Nobody can see it, or nobody wants to: no fade.
        let settle = self.session_locked
            || self.screens_dark()
            || !theme.animations
            || theme.animation_ms == 0;
        let output = self.output_rect_physical();
        let changed = self.backdrop.tick(
            (output.width, output.height),
            theme,
            self.light.now,
            settle,
            self.motion_now(),
        );
        self.surface_dirty |= changed;
    }
}
