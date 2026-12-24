//! Scrolling: one input event turned into the `wl_pointer` axis events a client needs.
//!
//! Owns the translation only; who gets the events is decided by the pointer's focus
//! (`wayland_headless`).
//!
//! Three things have to arrive, not just the distance:
//! - **The end of a touchpad scroll.** When the fingers leave the touchpad, libinput reports a
//!   distance of exactly zero, and `wl_pointer` requires an `axis_stop` for it. Toolkits treat
//!   everything up to the stop as one gesture on the thing it began on.
//! - **Wheel steps**, in 120ths of a notch (`axis_value120`, `axis_discrete` for old clients).
//! - **The source**, by which clients choose between the two.
//!
//! # Research
//! The rules are those of the `wl_pointer` protocol text and of Smithay's
//! `AxisFrame` documentation, which requires a stop for finger scrolling; the example
//! compositor `anvil` maps libinput's events the same way. No code was copied.

use smithay::backend::input::{Axis, AxisSource, InputBackend, PointerAxisEvent};
use smithay::input::pointer::AxisFrame;

/// Logical pixels per 120th of a wheel notch, for wheels that report steps only: 15 a notch,
/// as libinput does.
const PIXELS_PER_V120: f64 = 1.0 / 8.0;

/// Movement on one axis. Both fields are `None` if the event says nothing about the axis.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollStep {
    /// Distance in logical pixels. Zero from a touchpad means the fingers were lifted.
    pub pixels: Option<f64>,
    /// Wheel movement in 120ths of a notch.
    pub v120: Option<f64>,
}

/// One scroll event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scroll {
    /// Sideways movement, positive to the right.
    pub horizontal: ScrollStep,
    /// Movement up and down, positive downwards.
    pub vertical: ScrollStep,
    /// What was moved.
    pub source: AxisSource,
}

impl Scroll {
    /// Reads an input backend's event.
    pub fn from_event<B: InputBackend>(event: &impl PointerAxisEvent<B>) -> Self {
        let step = |axis| ScrollStep {
            pixels: event.amount(axis),
            v120: event.amount_v120(axis),
        };
        Self {
            horizontal: step(Axis::Horizontal),
            vertical: step(Axis::Vertical),
            source: event.source(),
        }
    }

    /// The events for the client, or `None` if there is nothing to tell it.
    #[must_use]
    pub fn frame(&self, time: u32) -> Option<AxisFrame> {
        let mut frame = AxisFrame::new(time).source(self.source);
        let mut any = false;
        for (axis, step) in [
            (Axis::Horizontal, self.horizontal),
            (Axis::Vertical, self.vertical),
        ] {
            let steps = step.v120.map_or(0, whole_steps);
            let pixels = step
                .pixels
                .or_else(|| step.v120.map(|v120| v120 * PIXELS_PER_V120))
                .filter(|pixels| pixels.is_finite());
            if steps != 0 {
                frame = frame.v120(axis, steps);
                any = true;
            }
            match pixels {
                Some(pixels) if pixels != 0.0 => {
                    frame = frame.value(axis, pixels);
                    any = true;
                }
                Some(_) if self.source == AxisSource::Finger => {
                    frame = frame.stop(axis);
                    any = true;
                }
                _ => {}
            }
        }
        any.then_some(frame)
    }
}

/// Whole 120ths. `NaN` becomes 0 and huge values the largest there is.
#[allow(clippy::cast_possible_truncation)] // `as` saturates.
const fn whole_steps(v120: f64) -> i32 {
    v120.round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn step(pixels: Option<f64>, v120: Option<f64>) -> ScrollStep {
        ScrollStep { pixels, v120 }
    }

    fn vertical(source: AxisSource, vertical: ScrollStep) -> Option<AxisFrame> {
        Scroll {
            horizontal: ScrollStep::default(),
            vertical,
            source,
        }
        .frame(7)
    }

    #[test]
    fn lifting_the_fingers_stops_only_the_axis_that_reports_it() -> Result<(), &'static str> {
        let frame =
            vertical(AxisSource::Finger, step(Some(0.0), None)).ok_or("the stop was dropped")?;
        assert_eq!((frame.stop, frame.axis), ((false, true), (0.0, 0.0)));
        assert_eq!((frame.source, frame.time), (Some(AxisSource::Finger), 7));
        let moving = vertical(AxisSource::Finger, step(Some(-3.5), None)).ok_or("no movement")?;
        assert_eq!((moving.stop, moving.axis), ((false, false), (0.0, -3.5)));
        Ok(())
    }

    #[test]
    fn a_wheel_reports_pixels_and_steps_and_never_stops() -> Result<(), &'static str> {
        let frame =
            vertical(AxisSource::Wheel, step(Some(15.0), Some(120.0))).ok_or("no movement")?;
        assert_eq!((frame.axis, frame.v120), ((0.0, 15.0), Some((0, 120))));
        assert_eq!(frame.stop, (false, false));
        // Steps only: the pixels are worked out.
        let bare = vertical(AxisSource::Wheel, step(None, Some(-240.0))).ok_or("no movement")?;
        assert_eq!((bare.axis, bare.v120), ((0.0, -30.0), Some((0, -240))));
        assert!(vertical(AxisSource::Wheel, step(Some(0.0), Some(0.0))).is_none());
        Ok(())
    }

    #[test]
    fn nothing_and_nonsense_reach_no_client() {
        assert!(vertical(AxisSource::Finger, ScrollStep::default()).is_none());
        assert!(vertical(AxisSource::Finger, step(Some(f64::NAN), None)).is_none());
        assert!(vertical(AxisSource::Wheel, step(None, Some(f64::NAN))).is_none());
    }
}
