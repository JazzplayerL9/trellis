//! Touchpad gestures: three fingers change the workspace, the rest goes to the program under the
//! pointer (`pointer-gestures-unstable-v1`).
//!
//! The rules for three fingers, and where they come from, are in [`crate::touch_gesture`].
//! A gesture belongs to whom it began with until it ends. Nobody gets one that begins on a dark
//! screen, which it lights. While the session is locked, a window is being dragged, or the
//! setting `input.three_finger_tag_swipe` is off, three fingers change nothing. If something else
//! changes the workspace meanwhile, the gesture is over.
//!
//! The next workspace comes along with the fingers as it was when it was last seen
//! ([`crate::look::motion::Motions::pull`]). Until they lift this is a picture only: focus and
//! input stay where they are.

use smithay::delegate_pointer_gestures;
use smithay::input::pointer::{
    GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent,
};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::pointer_gestures::PointerGesturesState;

use super::{HeadlessError, HeadlessWaylandServer, HeadlessWaylandState};
use crate::CompositorAction;
use crate::look::motion::Shown;
use crate::tags::TagMask;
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
    /// It may change the workspace, which has these tags now.
    Ours(Swipe, u16),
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
                GoingOn::Ours(Swipe::default(), self.core.primary_output_view().0)
            } else {
                GoingOn::Programs
            };
        }
        let natural = self.core.config().input.touchpad_natural_scroll;
        let shown = self.core.primary_output_view().0;
        let share = match &mut self.gestures.going_on {
            GoingOn::Nobodys => None,
            GoingOn::Programs => {
                self.tell_program(gesture);
                None
            }
            GoingOn::Ours(_, tags) if *tags != shown => {
                self.gestures.going_on = GoingOn::Nobodys;
                self.motions.let_go(self.motion_now());
                None
            }
            GoingOn::Ours(swipe, _) => match gesture.what {
                What::SwipeUpdate(x, y) => {
                    swipe.moved(time, x, y);
                    swipe.share(natural)
                }
                What::SwipeEnd(cancelled) => {
                    let swipe = std::mem::take(swipe);
                    self.gestures.going_on = GoingOn::Nobodys;
                    if cancelled || self.session_locked || self.is_dragging() {
                        return None;
                    }
                    return swipe.lifted(time, natural);
                }
                _ => None,
            },
        };
        if let Some(share) = share.filter(|_| !self.session_locked && !self.is_dragging()) {
            self.pull_workspace(share, shown);
        }
        None
    }

    /// Shows the workspaces as fingers have them: those `shown` a `share` of the screen to the right
    /// (to the left if negative), and the next one on the side that comes free.
    fn pull_workspace(&mut self, share: f64, shown: u16) {
        let (neighbour, side) = if share < 0.0 {
            (Neighbour::Next, 1.0)
        } else {
            (Neighbour::Previous, -1.0)
        };
        let width = f64::from(self.output_rect().width);
        let Some(tag) = neighbour.of(shown) else {
            self.motions.pull(0.0, side * width, Some(Vec::new()));
            return;
        };
        let beside = side * width;
        let known = self.motions.pulled_from() == Some(beside);
        let others = (!known).then(|| self.windows_on_tag(tag));
        self.motions.pull(share * width, beside, others);
    }

    /// The windows on `tag`, from the back, where they are or were when it was last seen.
    fn windows_on_tag(&self, tag: u8) -> Vec<Shown> {
        let wm = self.presented_wm_state();
        let tag = TagMask::from_tag(tag).unwrap_or_default().bits();
        let windows = wm.windows.iter().filter(|w| w.tag_mask & tag != 0);
        let windows = self.stacked(windows.collect());
        let shown = windows.into_iter().map(|w| Shown {
            id: w.id,
            rect: w.geometry,
        });
        shown.collect()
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
        let ended = matches!(gesture.what, What::SwipeEnd(_));
        let asked = self.state.touch_gesture(gesture);
        let shown = self.state.core.primary_output_view().0;
        let tag = asked.and_then(|neighbour| neighbour.of(shown));
        if let Some(tag) = tag {
            self.close_key_sheet();
            self.close_zone_editor();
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
        if ended && self.state.core.primary_output_view().0 == shown {
            // It stays: what the fingers moved goes back.
            let now = self.state.motion_now();
            self.state.motions.let_go(now);
        }
        self.display.flush_clients()?;
        Ok(tag.is_some())
    }
}

delegate_pointer_gestures!(HeadlessWaylandState);
