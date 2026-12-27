//! Which surface of a window or menu the pointer is on.
//!
//! A window can be put together from several surfaces (`wl_subsurface`). Most only show
//! something and let the pointer through (an empty input region), such as the picture of a
//! video. Others are there to be clicked: browsers build their bubbles ("Save address?") this
//! way, and libdecor its title bars.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! **`wl_surface.set_input_region`** and **`wl_subsurface`** (core protocol, MIT): the pointer
//! belongs to the topmost surface whose input region it is in. **Smithay** 0.7 (MIT) has
//! `under_from_surface_tree` for it, which needs its own renderer's buffer state.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    SurfaceAttributes, SurfaceData, TraversalAction, with_surface_tree_upward,
};
use smithay::wayland::viewporter::ViewportCachedState;

use super::{HeadlessWaylandState, subsurface_loc};

impl HeadlessWaylandState {
    /// The topmost subsurface of `root` at the pointer that takes it, or else `root`; with its
    /// place. `root` is at `origin`.
    pub(super) fn surface_under_pointer(
        &self,
        root: WlSurface,
        origin: Point<i32, Logical>,
    ) -> (WlSurface, Point<f64, Logical>) {
        let pointer = Point::<f64, Logical>::from(self.pointer_pos);
        let mut hit = None;
        with_surface_tree_upward(
            &root,
            origin,
            |_, states, parent| TraversalAction::DoChildren(*parent + subsurface_loc(states)),
            |surface, states, parent| {
                let at = (*parent + subsurface_loc(states)).to_f64();
                // From the lowest to the topmost: the last one wins.
                if *surface != root && self.takes_pointer(surface, states, pointer - at) {
                    hit = Some((surface.clone(), at));
                }
            },
            |_, _, _| true,
        );
        hit.unwrap_or_else(|| (root, origin.to_f64()))
    }

    /// Whether `surface` shows something at its own `point` and wants the pointer there.
    fn takes_pointer(
        &self,
        surface: &WlSurface,
        states: &SurfaceData,
        point: Point<f64, Logical>,
    ) -> bool {
        // Without a buffer it is not shown.
        let Some((width, height)) = self.committed_logical_size(&surface.id()) else {
            return false;
        };
        let scaled = states
            .cached_state
            .get::<ViewportCachedState>()
            .current()
            .size();
        let (width, height) = scaled.map_or_else(
            || (f64::from(width), f64::from(height)),
            |size| (f64::from(size.w), f64::from(size.h)),
        );
        let inside = point.x >= 0.0 && point.y >= 0.0 && point.x < width && point.y < height;
        inside
            && states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .input_region
                .as_ref()
                .is_none_or(|region| region.contains(point.to_i32_floor()))
    }
}
