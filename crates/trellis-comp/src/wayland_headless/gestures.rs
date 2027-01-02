//! Touchpad gestures: three fingers change the workspace, the rest goes to the program under the
//! pointer (`pointer-gestures-unstable-v1`).
//!
//! The rules for three fingers, and where they come from, are in [`crate::touch_gesture`].
//! A gesture belongs to whom it began with until it ends. Nobody gets one that begins on a dark
//! screen, which it lights. While the session is locked, a window is being dragged, or the
//! setting `input.three_finger_tag_swipe` is off, three fingers change nothing.

use smithay::delegate_pointer_gestures;
use smithay::input::pointer::{
    GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent,
};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::pointer_gestures::PointerGesturesState;

use super::{HeadlessError, HeadlessWaylandServer, HeadlessWaylandState};
use crate::CompositorAction;
use crate::touch_gesture::{FINGERS, Neighbour, Swipe, TouchGesture, What};

/// The gesture protocol, and the gesture that is going on.
#[derive(Debug)]
pub(super) struct Gestures {
    _global: PointerGesturesState,
    going_on: GoingOn,
}

/// Whose gesture it is.
#[derive(Debug, Default)]
enum GoingOn {
    /// There is none, or it is not for anyone.
    #[default]
    Nobodys,
    /// The program's under the pointer.
    Programs,
    /// It may change the workspace.
    Ours(Swipe),
}

impl Gestures {
    pub(super) fn new(display: &DisplayHandle) -> Self {
        Self {
            _global: PointerGesturesState::new::<HeadlessWaylandState>(display),
            going_on: GoingOn::Nobodys,
        }
    }
}

impl HeadlessWaylandState {
    /// Takes `gesture`, and says if it asks for another workspace.
    fn touch_gesture(&mut self, gesture: TouchGesture) -> Option<Neighbour> {
        let dark = self.screens_dark();
        self.notify_input_activity();
        let time = gesture.time;
        if let What::SwipeBegin(_) | What::PinchBegin(_) | What::HoldBegin(_) = gesture.what {
            let ours = gesture.what == What::SwipeBegin(FINGERS)
                && self.core.config().input.three_finger_tag_swipe
                && !self.session_locked;
            self.gestures.going_on = if dark {
                GoingOn::Nobodys
            } else if ours {
                GoingOn::Ours(Swipe::default())
            } else {
                GoingOn::Programs
            };
        }
        match &mut self.gestures.going_on {
            GoingOn::Nobodys => None,
            GoingOn::Programs => {
                self.tell_program(gesture);
                None
            }
            GoingOn::Ours(swipe) => match gesture.what {
                What::SwipeUpdate(x, y) => {
                    swipe.moved(time, x, y);
                    None
                }
                What::SwipeEnd(cancelled) => {
                    let swipe = std::mem::take(swipe);
                    self.gestures.going_on = GoingOn::Nobodys;
                    if cancelled || self.session_locked || self.is_dragging() {
                        return None;
                    }
                    let natural = self.core.config().input.touchpad_natural_scroll;
                    swipe.lifted(time, natural)
                }
                _ => None,
            },
        }
    }

    /// Passes `gesture` on to the program under the pointer.
    fn tell_program(&mut self, gesture: TouchGesture) {
        let TouchGesture { time, what } = gesture;
        let pointer = self.pointer.clone();
        let serial = self.alloc_serial();
        match what {
            What::SwipeBegin(fingers) => {
                let event = GestureSwipeBeginEvent {
                    serial,
                    time,
                    fingers,
                };
                pointer.gesture_swipe_begin(self, &event);
            }
            What::SwipeUpdate(x, y) => {
                let delta = (x, y).into();
                pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta });
            }
            What::SwipeEnd(cancelled) => {
                let event = GestureSwipeEndEvent {
                    serial,
                    time,
                    cancelled,
                };
                pointer.gesture_swipe_end(self, &event);
            }
            What::PinchBegin(fingers) => {
                let event = GesturePinchBeginEvent {
                    serial,
                    time,
                    fingers,
                };
                pointer.gesture_pinch_begin(self, &event);
            }
            What::PinchUpdate {
                delta,
                scale,
                rotation,
            } => {
                let event = GesturePinchUpdateEvent {
                    time,
                    delta: delta.into(),
                    scale,
                    rotation,
                };
                pointer.gesture_pinch_update(self, &event);
            }
            What::PinchEnd(cancelled) => {
                let event = GesturePinchEndEvent {
                    serial,
                    time,
                    cancelled,
                };
                pointer.gesture_pinch_end(self, &event);
            }
            What::HoldBegin(fingers) => {
                let event = GestureHoldBeginEvent {
                    serial,
                    time,
                    fingers,
                };
                pointer.gesture_hold_begin(self, &event);
            }
            What::HoldEnd(cancelled) => {
                let event = GestureHoldEndEvent {
                    serial,
                    time,
                    cancelled,
                };
                pointer.gesture_hold_end(self, &event);
            }
        }
    }
}

impl HeadlessWaylandServer {
    /// Takes a touchpad gesture. Returns whether it changed the workspace.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if telling the clients fails.
    pub fn handle_touch_gesture(&mut self, gesture: TouchGesture) -> Result<bool, HeadlessError> {
        let asked = self.state.touch_gesture(gesture);
        let shown = self.state.core.primary_output_view().0;
        let tag = asked.and_then(|neighbour| neighbour.of(shown));
        if let Some(tag) = tag {
            self.close_key_sheet();
            self.close_clipboard_list();
            let _ = self
                .state
                .core
                .execute_action(CompositorAction::ViewTag(tag));
            if self.state.core.focused_window_id().is_some() {
                self.state.release_on_demand_layer();
            }
            self.state.after_core_change();
        }
        self.display.flush_clients()?;
        Ok(tag.is_some())
    }
}

delegate_pointer_gestures!(HeadlessWaylandState);
