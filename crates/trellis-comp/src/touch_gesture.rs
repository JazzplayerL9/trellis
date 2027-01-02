//! Touchpad gestures: what the touchpad reports, and when three fingers ask for the next
//! workspace.
//!
//! Owns the decision only. Who is told, and that the workspace changes, is done in
//! `wayland_headless::gestures`.
//!
//! - Three fingers sideways are ours, if the setting says so. All other gestures belong to the
//!   program under the pointer, such as a pinch that makes a page larger.
//! - The picture goes with the fingers, and the workspace changes once they lift, so going back
//!   with them is a way out.
//! - It counts as soon as the fingers went 200 pixels, or left the touchpad quickly.
//!
//! # Research
//! Read 2027-01-02: GNOME (`swipeTracker.js`), `KWin` (`gestures.cpp`, `virtualdesktops.cpp`),
//! niri (`input/mod.rs`) and Hyprland (`UnifiedWorkspaceSwipeGesture.cpp`). All decide when the
//! fingers lift. GNOME has the best rule, by way or by speed, so a short quick stroke is enough;
//! the direction is settled after 16 pixels there and in niri, and follows "natural scrolling".
//! The picture goes with the fingers as in all of them, a workspace for GNOME's 400 pixels; past
//! the last one it does not move.

use smithay::backend::input::{
    Event as _, GestureBeginEvent as _, GestureEndEvent as _, GesturePinchUpdateEvent as _,
    GestureSwipeUpdateEvent as _, InputBackend, InputEvent,
};

/// Fingers of the gesture that changes the workspace.
pub const FINGERS: u32 = 3;

/// Movement in pixels after which it is settled whether it goes sideways.
const SETTLED: f64 = 16.0;

/// Movement in pixels that moves the picture by a whole workspace, as in GNOME.
const WORKSPACE: f64 = 400.0;

/// Movement in pixels that is enough however slow it was.
const FAR: f64 = WORKSPACE / 2.0;

/// Speed in pixels per millisecond that is enough for a short way.
const FAST: f64 = 0.6;

/// The speed is that of the last movements, within this many milliseconds.
const RECENT_MS: u32 = 150;

/// One thing that fingers on a touchpad did, with its time in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchGesture {
    /// When.
    pub time: u32,
    /// What.
    pub what: What,
}

/// What fingers on a touchpad did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What {
    /// This many fingers begin to move together.
    SwipeBegin(u32),
    /// They moved, right and down.
    SwipeUpdate(f64, f64),
    /// They were lifted, or (`true`) it turned out to be something else.
    SwipeEnd(bool),
    /// This many fingers begin to move apart, together or around.
    PinchBegin(u32),
    /// They did.
    PinchUpdate {
        /// The movement of all, right and down.
        delta: (f64, f64),
        /// The distance between them, compared to the beginning.
        scale: f64,
        /// The turn since the last event, in degrees clockwise.
        rotation: f64,
    },
    /// As [`Self::SwipeEnd`].
    PinchEnd(bool),
    /// This many fingers lie still.
    HoldBegin(u32),
    /// As [`Self::SwipeEnd`].
    HoldEnd(bool),
}

impl TouchGesture {
    /// Reads an input backend's event. `None` if it is not a gesture.
    pub fn from_event<B: InputBackend>(event: &InputEvent<B>) -> Option<Self> {
        let (time, what) = match event {
            InputEvent::GestureSwipeBegin { event } => {
                (event.time_msec(), What::SwipeBegin(event.fingers()))
            }
            InputEvent::GestureSwipeUpdate { event } => (
                event.time_msec(),
                What::SwipeUpdate(event.delta_x(), event.delta_y()),
            ),
            InputEvent::GestureSwipeEnd { event } => {
                (event.time_msec(), What::SwipeEnd(event.cancelled()))
            }
            InputEvent::GesturePinchBegin { event } => {
                (event.time_msec(), What::PinchBegin(event.fingers()))
            }
            InputEvent::GesturePinchUpdate { event } => (
                event.time_msec(),
                What::PinchUpdate {
                    delta: (event.delta_x(), event.delta_y()),
                    scale: event.scale(),
                    rotation: event.rotation(),
                },
            ),
            InputEvent::GesturePinchEnd { event } => {
                (event.time_msec(), What::PinchEnd(event.cancelled()))
            }
            InputEvent::GestureHoldBegin { event } => {
                (event.time_msec(), What::HoldBegin(event.fingers()))
            }
            InputEvent::GestureHoldEnd { event } => {
                (event.time_msec(), What::HoldEnd(event.cancelled()))
            }
            _ => return None,
        };
        Some(Self { time, what })
    }
}

/// Which workspace a swipe asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Neighbour {
    /// The one with the next lower number.
    Previous,
    /// The one with the next higher number.
    Next,
}

impl Neighbour {
    /// The tag next to those in the mask `shown`. `None` at the end: it does not go round.
    #[must_use]
    pub fn of(self, shown: u16) -> Option<u8> {
        let shown = crate::tags::TagMask::from_raw(shown);
        let mut tags = (1..=9).filter(|tag| shown.contains_tag(*tag));
        match self {
            Self::Previous => tags.next()?.checked_sub(1).filter(|tag| *tag > 0),
            Self::Next => tags.next_back()?.checked_add(1).filter(|tag| *tag <= 9),
        }
    }
}

/// A swipe with [`FINGERS`] that is going on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Swipe {
    x: f64,
    y: f64,
    /// Whether it goes sideways, once that is settled.
    sideways: Option<bool>,
    /// The last movements sideways, with their time.
    recent: Vec<(u32, f64)>,
}

impl Swipe {
    /// The fingers moved.
    pub fn moved(&mut self, time: u32, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        self.x += x;
        self.y += y;
        if self.sideways.is_none() && self.x.hypot(self.y) >= SETTLED {
            self.sideways = Some(self.x.abs() > self.y.abs());
        }
        self.forget(time);
        self.recent.push((time, x));
    }

    /// How far the picture is to the right now, as a share of the screen from -1 to 1. `None` as
    /// long as it is not settled that it goes sideways. `natural` as in [`Self::lifted`].
    #[must_use]
    pub fn share(&self, natural: bool) -> Option<f64> {
        self.sideways.filter(|sideways| *sideways)?;
        // From where it was settled, so that the picture does not jump.
        let way = (self.x.abs() - SETTLED).max(0.0).copysign(self.x);
        let way = if natural { way } else { -way };
        Some((way / WORKSPACE).clamp(-1.0, 1.0))
    }

    fn forget(&mut self, now: u32) {
        self.recent
            .retain(|(time, _)| now.wrapping_sub(*time) <= RECENT_MS);
    }

    /// The fingers were lifted. With `natural` scrolling the content goes with them, so to the
    /// left is on to the next one.
    #[must_use]
    pub fn lifted(mut self, time: u32, natural: bool) -> Option<Neighbour> {
        if self.sideways != Some(true) {
            return None;
        }
        self.forget(time);
        let begun = self.recent.first().map_or(time, |(begun, _)| *begun);
        let way: f64 = self.recent.iter().map(|(_, x)| x).sum();
        // One event alone has no duration; then a frame of the touchpad is a fair guess.
        let speed = way / f64::from(time.wrapping_sub(begun).max(8));
        let by = if speed.abs() >= FAST { speed } else { self.x };
        // Quickly back to where it began is a way out, not a stroke the other way.
        if (speed.abs() < FAST && self.x.abs() < FAR) || by.signum() * self.x.signum() < 0.0 {
            return None;
        }
        Some(if (by < 0.0) == natural {
            Neighbour::Next
        } else {
            Neighbour::Previous
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves by each step, one every 10 ms, and lifts the fingers `wait` ms after the last.
    fn swipe(steps: &[(f64, f64)], wait: u32, natural: bool) -> Option<Neighbour> {
        let mut swipe = Swipe::default();
        let mut time = u32::MAX - 20;
        for (x, y) in steps {
            time = time.wrapping_add(10);
            swipe.moved(time, *x, *y);
        }
        swipe.lifted(time.wrapping_add(wait), natural)
    }

    #[test]
    fn a_long_way_or_a_quick_stroke_changes_the_workspace() {
        use Neighbour::{Next, Previous};
        let slow = [(-2.0, 0.0); 110];
        assert_eq!(swipe(&slow, 400, true), Some(Next));
        assert_eq!(swipe(&slow, 400, false), Some(Previous));
        assert_eq!(swipe(&[(-2.0, 0.0); 60], 400, true), None, "not far enough");
        assert_eq!(swipe(&[(12.0, 1.0); 6], 0, true), Some(Previous), "quick");
        assert_eq!(swipe(&[(12.0, 1.0); 6], 400, true), None, "then it stopped");
    }

    #[test]
    fn the_picture_goes_with_the_fingers() {
        let mut swipe = Swipe::default();
        swipe.moved(0, -10.0, 1.0);
        assert_eq!(swipe.share(true), None, "not settled");
        swipe.moved(10, -106.0, 1.0);
        assert_eq!(swipe.share(true), Some(-0.25));
        assert_eq!(swipe.share(false), Some(0.25));
        swipe.moved(20, -900.0, 1.0);
        assert_eq!(swipe.share(true), Some(-1.0), "no further than one");
        let mut up = Swipe::default();
        up.moved(0, 3.0, 40.0);
        assert_eq!(up.share(true), None);
    }

    #[test]
    fn up_and_down_or_back_again_does_nothing() {
        assert_eq!(swipe(&[(3.0, 30.0); 20], 0, true), None);
        // Settled as up, whatever comes after.
        let turned = [&[(0.0, 9.0); 2][..], &[(-30.0, 0.0); 20]].concat();
        assert_eq!(swipe(&turned, 0, true), None);
        let back = [&[(-10.0, 0.0); 25][..], &[(10.0, 0.0); 15]].concat();
        assert_eq!(swipe(&back, 0, true), None);
        assert_eq!(swipe(&[], 0, true), None);
        assert_eq!(
            swipe(&[(f64::NAN, 0.0), (0.0, f64::INFINITY)], 0, true),
            None
        );
    }

    #[test]
    fn the_neighbour_is_next_to_all_that_is_shown() {
        use Neighbour::{Next, Previous};
        assert_eq!((Previous.of(0b1), Next.of(0b1)), (None, Some(2)));
        assert_eq!(
            (Previous.of(0b1_0100), Next.of(0b1_0100)),
            (Some(2), Some(6))
        );
        assert_eq!(
            (Previous.of(0b1_0000_0000), Next.of(0b1_0000_0000)),
            (Some(8), None)
        );
        assert_eq!((Previous.of(0), Next.of(0)), (None, None));
    }
}
