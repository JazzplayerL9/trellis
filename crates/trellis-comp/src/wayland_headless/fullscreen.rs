//! Fullscreen in the Wayland and X11 frontend. Which window may cover the screen is decided in
//! the core (`crate::workspace`, submodule `fullscreen`); this module answers the clients and
//! says what lies above and below the covering window.
//!
//! - **Stacking**, bottom to top: everything below, the bar, `top` layer surfaces that take no
//!   keyboard (desktop widgets, other bars), **the fullscreen window**, floating windows that got
//!   the focus since, menus, `top` surfaces that take the keyboard, the `overlay` layer. A `top`
//!   surface that takes the keyboard (the chat panel, the drawer, a launcher) was just opened by
//!   the user; below the window it would hold the keyboard unseen.
//! - **Drawing**: the window lies on black. A client that keeps a smaller size is centred, as
//!   xdg-shell asks ("position the surface in the center of the output and compensate with border
//!   fill covering the rest of the output"), and what lies below never shows through.
//! - **Transactions**: a fullscreen window takes part in them even if it floats, so the frame
//!   changes once, when the client has drawn its new size. Until then
//!   [`HeadlessWaylandState::shown_cover`] is what is on screen. Input follows the core at once,
//!   as everywhere.
//! - **Before the first map** a request is remembered and answered by the first configure.
//! - The output a client names is ignored: there is one.
//!
//! Maximize requests get the configure the protocol demands and change nothing.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{SurfaceCachedState, ToplevelSurface};
use smithay::wayland::viewporter::ViewportCachedState;
use trellis_proto::Rect;

use super::{DEFAULT_HEADLESS_OUTPUT, HeadlessWaylandState};

/// `size` in the middle of `area`; a side that does not fit starts at its edge and is cut.
fn centered(area: Rect, size: (u32, u32)) -> Rect {
    let (width, height) = (size.0.min(area.width), size.1.min(area.height));
    let half = |free: u32| i32::try_from(free / 2).unwrap_or(0);
    Rect {
        x: area.x.saturating_add(half(area.width - width)),
        y: area.y.saturating_add(half(area.height - height)),
        width,
        height,
    }
}

/// The logical size `root`'s client gives its window: the window geometry, else the viewport.
fn declared_client_size(root: &WlSurface) -> Option<(u32, u32)> {
    let sides = |w: i32, h: i32| {
        let (w, h) = (u32::try_from(w).ok()?, u32::try_from(h).ok()?);
        (w > 0 && h > 0).then_some((w, h))
    };
    with_states(root, |states| {
        let mut window = states.cached_state.get::<SurfaceCachedState>();
        let geometry = window.current().geometry;
        drop(window);
        let mut viewport = states.cached_state.get::<ViewportCachedState>();
        let shown = viewport.current().dst;
        drop(viewport);
        geometry
            .and_then(|geo| sides(geo.size.w, geo.size.h))
            .or_else(|| shown.and_then(|dst| sides(dst.w, dst.h)))
    })
}

impl HeadlessWaylandState {
    /// The fullscreen window in the core's layout, whether or not it has drawn anything.
    pub(super) fn core_cover(&self) -> Option<u64> {
        // Asked for every pointer motion, so skip the export in the usual case.
        if !self.core.any_fullscreen() {
            return None;
        }
        self.core
            .export_wm_state()
            .fullscreen_window_on(DEFAULT_HEADLESS_OUTPUT)
    }

    /// The fullscreen window that has the screen for itself: the core's, once it has content.
    /// (A program that is still starting must not leave a screen that takes no clicks.)
    pub(super) fn fullscreen_cover(&self) -> Option<u64> {
        let id = self.core_cover()?;
        self.window_roots()
            .iter()
            .any(|(window, root)| {
                let root = root.id();
                *window == id && (self.shm_for(&root).is_some() || self.dmabuf_for(&root).is_some())
            })
            .then_some(id)
    }

    /// The fullscreen window as it is on screen, for drawing.
    pub(super) fn presented_cover(&self) -> Option<u64> {
        if self.layout_txn.is_pending() {
            self.shown_cover
        } else {
            self.fullscreen_cover()
        }
    }

    /// Where the client of the Wayland window at `frame` is drawn: its content rectangle, or the
    /// middle of the screen if it covers the output with less than that.
    pub(super) fn client_rect(&self, root: &WlSurface, frame: Rect) -> Rect {
        let content = self.content_rect(frame);
        if !self.covers_output(content) {
            return content;
        }
        self.shown_client_size(root)
            .map_or(content, |size| centered(content, size))
    }

    /// Logical size of what `root` shows now: its window geometry, else its surface.
    pub(super) fn shown_client_size(&self, root: &WlSurface) -> Option<(u32, u32)> {
        let id = root.id();
        let sides = |w: i32, h: i32| {
            let (w, h) = (u32::try_from(w).ok()?, u32::try_from(h).ok()?);
            (w > 0 && h > 0).then_some((w, h))
        };
        // The window geometry belongs to the live buffer, not to one kept by a transaction.
        let live = (!self.saved_buffers.contains_key(&id))
            .then(|| declared_client_size(root))
            .flatten();
        live.or_else(|| {
            if let Some(buf) = self.shm_for(&id) {
                let scale = buf.buffer_scale.max(1);
                return Some((buf.width / scale, buf.height / scale));
            }
            let committed = self.dmabuf_for(&id)?;
            let size = smithay::backend::allocator::Buffer::size(&committed.dmabuf);
            let (w, h) = sides(size.w, size.h)?;
            let scale = committed.buffer_scale.max(1);
            Some((w / scale, h / scale))
        })
    }

    /// Logical size of what the client of `root` drew last, even if a layout transaction still
    /// shows an older picture.
    pub(super) fn drawn_client_size(&self, root: &WlSurface) -> Option<(u32, u32)> {
        let buffer = self.committed_logical_size(&root.id())?;
        Some(declared_client_size(root).unwrap_or(buffer))
    }

    /// Answers `xdg_toplevel.set_fullscreen` and `unset_fullscreen`.
    pub(super) fn request_fullscreen(&mut self, surface: &ToplevelSurface, on: bool) {
        let id = surface.wl_surface().id();
        let Some(window) = self.toplevels.get(&id).map(|t| t.window_id) else {
            if on {
                self.fullscreen_on_map.insert(id);
            } else {
                self.fullscreen_on_map.remove(&id);
            }
            return;
        };
        let was = self.core.is_fullscreen(window);
        if self.core.set_fullscreen(window, on) == was {
            // Refused, or nothing to do: the client is still owed an answer.
            surface.send_configure();
        } else {
            self.after_core_change();
        }
    }

    /// The same for managed X11 window `window`.
    pub(crate) fn request_x11_fullscreen(&mut self, window: u64, on: bool) {
        let _ = self.core.set_fullscreen(window, on);
        // Also writes the state back to a client whose request was refused.
        self.after_core_change();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_client_is_centred_and_a_large_one_starts_at_the_edge() {
        let area = Rect {
            x: 0,
            y: 0,
            width: 101,
            height: 50,
        };
        let small = Rect {
            x: 45,
            y: 15,
            width: 11,
            height: 20,
        };
        assert_eq!(centered(area, (11, 20)), small);
        assert_eq!(centered(area, (500, 50)), area);
        assert_eq!(centered(area, (101, 90)), area);
    }
}
