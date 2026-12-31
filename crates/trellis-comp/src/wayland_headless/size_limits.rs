//! The least and greatest sizes that clients declare, for the tiling layouts.
//!
//! A tile smaller than its window is cut off: buttons at the right or bottom edge are out of
//! reach. So the layout is told how small a window can be, and gives it that much if there is
//! room (`trellis_layout::geometry::shares_within`). A window that cannot fill its tile leaves
//! the rest to the others.
//!
//! A Wayland client may change its limits with any commit, an X11 client with
//! `WM_NORMAL_HINTS`; the tiles follow.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use super::HeadlessWaylandState;
use crate::xwayland_bridge::x11_size_limits;

/// A width and a height, `0` for none.
type Sides = (u32, u32);

impl HeadlessWaylandState {
    /// The least and greatest size of the content of window `id`, as its client declares them.
    pub(super) fn declared_limits(&self, id: u64) -> Option<(Sides, Sides)> {
        let side = |v: i32| u32::try_from(v).unwrap_or(0);
        if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == id) {
            let (min, max) = with_states(tracked.surface.wl_surface(), |states| {
                let mut cached = states.cached_state.get::<SurfaceCachedState>();
                let now = *cached.current();
                drop(cached);
                (now.min_size, now.max_size)
            });
            return Some(((side(min.w), side(min.h)), (side(max.w), side(max.h))));
        }
        let mut x11 = self.x11_windows.values();
        let window = x11.find(|x| x.window_id == Some(id))?;
        Some(x11_size_limits(&window.surface))
    }

    /// Tells the core how small and how large the frame of window `id` may be. `true` if tiles moved.
    pub(crate) fn note_size_limits(&mut self, id: u64) -> bool {
        let Some((least, most)) = self.declared_limits(id) else {
            return false;
        };
        let borders = u32::from(self.core.config().theme.border_px).saturating_mul(2);
        let frame = |side: u32| {
            if side == 0 {
                0
            } else {
                side.saturating_add(borders)
            }
        };
        let both = |(width, height): Sides| (frame(width), frame(height));
        self.core.set_frame_limits(id, both(least), both(most))
    }

    /// `surface` committed: its client may have changed the limits.
    pub(super) fn note_size_limits_commit(&mut self, surface: &WlSurface) {
        if let Some(id) = self.toplevels.get(&surface.id()).map(|t| t.window_id)
            && self.note_size_limits(id)
        {
            self.after_core_change();
        }
    }
}
