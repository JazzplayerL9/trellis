//! Holding the pointer for games and 3D programs, and telling them how the mouse moves.
//!
//! - `zwp_pointer_constraints_v1`: a client *locks* the pointer in place, or *confines* it to a
//!   region of its surface.
//! - `zwp_relative_pointer_v1`: every movement of the mouse as it was, also while the pointer
//!   is locked or at the edge of the screen, with and without acceleration.
//!
//! `Xwayland` uses both for X11 programs that grab the pointer.
//!
//! # When a constraint holds
//! Only while its surface has the pointer **and** the keyboard, the session is unlocked, no
//! window is dragged, Super is up, and the pointer is in the region asked for. So the lock
//! screen, the power menu, the launcher, the chat panel and every change of focus end it by
//! themselves, and it comes back when the window has both again.
//!
//! **Super always frees the pointer**, whatever the client does: the constraint ends with the
//! key press and does not come back until the window is clicked, or gets the keyboard anew. A
//! pointer freed this way is shown even if the client hides it.
//!
//! # Afterwards
//! A client may say where it drew a pointer of its own while the real one was locked. When the
//! lock ends with the pointer still on the window, the real one appears there; when something
//! else took the focus it stays where it is.
//!
//! # Known limits
//! Constraints on a subsurface never hold, because Trellis sends pointer events to the main
//! surface of a window only.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-25
//! **pointer-constraints-unstable-v1** and **relative-pointer-unstable-v1** (MIT): the
//! compositor decides when a constraint is active; the region is the one asked for within the
//! input region. **sway** (`sway/input/cursor.c`, MIT): the hint is where the pointer goes when
//! a lock ends; relative motion also from absolute devices. **cosmic-comp** (GPL, behaviour
//! only): keyboard focus is required too, and a hint is dropped when the pointer had to leave.
//! **niri** (GPL, behaviour only) and **dwl** need the pointer only. No code was copied.

use smithay::delegate_pointer_constraints;
use smithay::delegate_relative_pointer;
use smithay::input::pointer::{PointerHandle, RelativeMotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    RectangleKind, RegionAttributes, SurfaceAttributes, with_states,
};
use smithay::wayland::pointer_constraints::{
    PointerConstraint, PointerConstraintsHandler, PointerConstraintsState, with_pointer_constraint,
};
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use trellis_pointer::{Region, confine};
use trellis_proto::Rect;

use super::HeadlessWaylandState;

/// One movement of the mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerMotion {
    /// How far the pointer moves, in logical pixels.
    pub delta: (f64, f64),
    /// How far the device moved, without acceleration.
    pub unaccelerated: (f64, f64),
    /// When, in microseconds.
    pub utime: u64,
}

impl From<PointerMotion> for RelativeMotionEvent {
    fn from(motion: PointerMotion) -> Self {
        Self {
            delta: motion.delta.into(),
            delta_unaccel: motion.unaccelerated.into(),
            utime: motion.utime,
        }
    }
}

/// The constraint that holds the pointer now, if any.
#[derive(Debug)]
struct Holding {
    surface: WlSurface,
    /// Locked in place rather than confined.
    locked: bool,
    /// Where the client drew its own pointer, on its surface.
    hint: Option<Point<f64, Logical>>,
}

/// Pointer constraints: the protocol objects and what holds now.
#[derive(Debug)]
pub(super) struct Constraints {
    _constraints: PointerConstraintsState,
    _relative: RelativePointerManagerState,
    holding: Option<Holding>,
    /// The surface that Super freed the pointer from.
    freed_from: Option<WlSurface>,
    /// The last position from a device that reports positions.
    last_absolute: Option<(f64, f64)>,
}

impl Constraints {
    pub(super) fn new(display: &DisplayHandle) -> Self {
        Self {
            _constraints: PointerConstraintsState::new::<HeadlessWaylandState>(display),
            _relative: RelativePointerManagerState::new::<HeadlessWaylandState>(display),
            holding: None,
            freed_from: None,
            last_absolute: None,
        }
    }
}

impl HeadlessWaylandState {
    /// Whether a client holds the pointer.
    #[must_use]
    pub const fn pointer_is_held(&self) -> bool {
        self.constraints.holding.is_some()
    }

    /// Whether Super freed the pointer from the window it is on.
    pub(super) fn pointer_was_freed(&self) -> bool {
        self.constraints.freed_from.is_some()
            && self.constraints.freed_from == self.pointer.current_focus()
    }

    /// Moves the pointer by what the mouse did, as far as a constraint lets it.
    pub fn handle_pointer_motion(&mut self, motion: &PointerMotion) {
        let still = |(x, y): (f64, f64)| x.abs() <= f64::EPSILON && y.abs() <= f64::EPSILON;
        if still(motion.delta) && still(motion.unaccelerated) {
            return;
        }
        let (x, y) = self.pointer_pos;
        self.move_pointer((x + motion.delta.0, y + motion.delta.1), (*motion).into());
    }

    /// The movement behind a new absolute position.
    pub(super) fn motion_to(&mut self, x: f64, y: f64) -> RelativeMotionEvent {
        let last = self.constraints.last_absolute.replace((x, y));
        let from = last.unwrap_or(self.pointer_pos);
        let delta = (x - from.0, y - from.1);
        PointerMotion {
            delta,
            unaccelerated: delta,
            utime: self.elapsed_us(),
        }
        .into()
    }

    pub(super) fn elapsed_us(&self) -> u64 {
        u64::try_from(self.start_time.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    /// Where the pointer may go on its way to `to`: `None` if it is locked in place.
    pub(super) fn constrain(&self, to: (f64, f64)) -> Option<(f64, f64)> {
        let Some(holding) = &self.constraints.holding else {
            return Some(to);
        };
        if holding.locked {
            return None;
        }
        let Some((surface, origin, bounds)) = self.focused_under_pointer() else {
            return Some(to);
        };
        let from = self.pointer_pos;
        let local = |at: (f64, f64)| (at.0 - origin.x, at.1 - origin.y);
        let regions = self.held_regions(&surface, bounds);
        let at = confine(local(from), local(to), &regions);
        Some((at.0 + origin.x, at.1 + origin.y))
    }

    /// Tells the client under the pointer how the mouse moved, without moving the pointer.
    pub(super) fn send_locked_motion(&mut self, motion: &RelativeMotionEvent) {
        let pointer = self.pointer.clone();
        pointer.relative_motion(self, None, motion);
        pointer.frame(self);
    }

    /// The surface that has both the pointer and the keyboard, where it is on the screen, and
    /// the part of it that is visible.
    fn focused_under_pointer(&self) -> Option<(WlSurface, Point<f64, Logical>, Rect)> {
        let focus = self.pointer.current_focus()?;
        if self.keyboard.current_focus().as_ref() != Some(&focus) {
            return None;
        }
        let hit = self.hit_under_pointer()?;
        let (surface, origin) = hit.surface.filter(|(surface, _)| *surface == focus)?;
        let id = hit.window?;
        let frame = self
            .core
            .export_wm_state()
            .windows
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.geometry)?;
        let client = self.client_rect(&surface, frame);
        let offset = origin.to_i32_round::<i32>();
        let bounds = Rect {
            x: client.x.saturating_sub(offset.x),
            y: client.y.saturating_sub(offset.y),
            ..client
        };
        Some((surface, origin, bounds))
    }

    /// What the constraint of `surface` keeps the pointer in: the visible part of the surface,
    /// its input region and the region asked for.
    fn held_regions(&self, surface: &WlSurface, bounds: Rect) -> Vec<Region> {
        let input = with_states(surface, |states| {
            let mut cached = states.cached_state.get::<SurfaceAttributes>();
            cached.current().input_region.as_ref().map(region_of)
        });
        let asked = with_pointer_constraint(surface, &self.pointer, |constraint| {
            constraint.and_then(|c| c.region().map(region_of))
        });
        let mut regions = vec![Region::from(bounds)];
        regions.extend(input);
        regions.extend(asked);
        regions
    }

    /// The surface whose constraint may hold now, if it has one and the pointer is in its region.
    fn constrainable(&self) -> Option<WlSurface> {
        if self.session_locked || self.is_dragging() || self.frees_pointer() {
            return None;
        }
        let focus = self.pointer.current_focus()?;
        if self.constraints.freed_from.as_ref() == Some(&focus)
            || !with_pointer_constraint(&focus, &self.pointer, |c| c.is_some())
        {
            return None;
        }
        let (surface, origin, bounds) = self.focused_under_pointer()?;
        let at = (self.pointer_pos.0 - origin.x, self.pointer_pos.1 - origin.y);
        let regions = self.held_regions(&surface, bounds);
        regions
            .iter()
            .all(|region| region.contains(at))
            .then_some(surface)
    }

    /// Brings constraints in line with where the pointer and the keyboard are. Called whenever
    /// one of them changes, and once per pump for what clients did.
    pub(super) fn refresh_constraint(&mut self) {
        let keyboard = self.keyboard.current_focus();
        if self
            .constraints
            .freed_from
            .as_ref()
            .is_some_and(|surface| keyboard.as_ref() != Some(surface))
        {
            self.constraints.freed_from = None;
        }
        let wanted = self.constrainable();
        if let Some(holding) = &self.constraints.holding {
            let holds = holding.surface.is_alive()
                && with_pointer_constraint(&holding.surface, &self.pointer, |constraint| {
                    constraint.is_some_and(|c| {
                        c.is_active()
                            && matches!(*c, PointerConstraint::Locked(_)) == holding.locked
                    })
                });
            if holds && wanted.as_ref() == Some(&holding.surface) {
                return;
            }
            self.let_pointer_go();
            return;
        }
        let Some(surface) = wanted else {
            return;
        };
        let locked = with_pointer_constraint(&surface, &self.pointer, |constraint| {
            constraint.map(|constraint| {
                constraint.activate();
                matches!(*constraint, PointerConstraint::Locked(_))
            })
        });
        self.constraints.holding = locked.map(|locked| Holding {
            surface,
            locked,
            hint: None,
        });
    }

    /// Ends what holds the pointer now. If it is still on the window, a locked one appears
    /// where the client drew its own.
    fn let_pointer_go(&mut self) {
        let Some(holding) = self.constraints.holding.take() else {
            return;
        };
        if !holding.surface.is_alive() {
            return;
        }
        with_pointer_constraint(&holding.surface, &self.pointer, |constraint| {
            if let Some(constraint) = constraint.filter(|c| c.is_active()) {
                constraint.deactivate();
            }
        });
        if let Some(hint) = holding.hint
            && let Some((surface, origin, bounds)) = self.focused_under_pointer()
            && surface == holding.surface
            && Region::from(bounds).contains((hint.x, hint.y))
        {
            let to = origin + hint;
            self.pointer_pos = (to.x, to.y);
            self.redraw_hints.cursor = true;
            self.sync_pointer_focus();
        }
    }

    /// A key went down: Super frees the pointer until the window is clicked.
    pub(super) fn key_may_free_pointer(&mut self) {
        if self.frees_pointer() && self.pointer_is_held() {
            self.constraints.freed_from = self.pointer.current_focus();
            self.redraw_hints.cursor = true;
            self.let_pointer_go();
        }
    }

    /// A click on the window gives it the pointer back.
    pub(super) fn click_may_hold_pointer(&mut self) {
        if self.pointer_was_freed() && !self.frees_pointer() {
            self.constraints.freed_from = None;
            self.redraw_hints.cursor = true;
        }
    }
}

/// `region` as `trellis-pointer` has it.
fn region_of(region: &RegionAttributes) -> Region {
    let side = |v: i32| u32::try_from(v).unwrap_or(0);
    let mut out = Region::default();
    for (kind, rect) in &region.rects {
        let rect = Rect {
            x: rect.loc.x,
            y: rect.loc.y,
            width: side(rect.size.w),
            height: side(rect.size.h),
        };
        match kind {
            RectangleKind::Add => out.add(rect),
            RectangleKind::Subtract => out.subtract(rect),
        }
    }
    out
}

impl PointerConstraintsHandler for HeadlessWaylandState {
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {
        self.refresh_constraint();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        if let Some(holding) = &mut self.constraints.holding
            && holding.surface == *surface
            && holding.locked
        {
            holding.hint = Some(location);
        }
    }
}
delegate_pointer_constraints!(HeadlessWaylandState);
delegate_relative_pointer!(HeadlessWaylandState);
