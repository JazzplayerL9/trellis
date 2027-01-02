//! Which windows a picture of the screen leaves black ([`trellis_proto::private_windows`]).
//!
//! It holds for every picture alike: the AI's, screen sharing and the user's own screenshots. One
//! rule for the whole compositor cannot be got around by taking the picture another way.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use trellis_proto::private_windows;
use trellis_proto::state::Rect;

use super::HeadlessWaylandState;
use super::scene::{SceneNode, SceneSurface};

impl HeadlessWaylandState {
    /// Whether windows of the program `app_id` are private.
    pub(super) fn is_private(&self, app_id: &str) -> bool {
        private_windows::is_private(app_id, &self.core.config().privacy.private_windows)
    }

    /// Whether the window `id` is private.
    pub(super) fn is_private_window(&self, id: u64) -> bool {
        self.core
            .window_summary(id)
            .is_some_and(|window| self.is_private(&window.app_id))
    }

    /// Whether `surface` belongs to a program with a private window: its menus and lists are
    /// windows of their own.
    pub(super) fn is_of_private_program(&self, surface: &WlSurface) -> bool {
        let client = surface.client();
        client.is_some()
            && self
                .toplevels
                .values()
                .filter(|window| window.surface.wl_surface().client() == client)
                .any(|window| self.is_private_window(window.window_id))
    }

    /// Whether an X11 program with a private window runs. X11 menus do not say reliably whose
    /// they are, so while one does they all count as its own.
    pub(super) fn has_private_x11_window(&self) -> bool {
        self.x11_windows
            .values()
            .filter_map(|window| window.window_id)
            .any(|id| self.is_private_window(id))
    }

    /// Whether a tab above `window` has the title of a private window.
    pub(super) fn has_private_tab(&self, window: u64) -> bool {
        self.core
            .tabs_of(window)
            .is_some_and(|(tabs, _)| tabs.iter().any(|id| self.is_private_window(*id)))
    }
}

/// Puts black where the surfaces of `node` are.
pub(super) fn black_out(node: &mut SceneNode<'_>) {
    let covered = node.surfaces.iter().map(|surface| surface.dst);
    let covered = covered.reduce(around);
    node.backing = node.backing.or(covered);
    node.surfaces = Vec::<SceneSurface<'_>>::new();
}

/// The smallest rectangle around both.
fn around(a: Rect, b: Rect) -> Rect {
    let end = |at: i32, length: u32| i64::from(at) + i64::from(length);
    let length = |from: i32, to: i64| u32::try_from(to - i64::from(from)).unwrap_or(u32::MAX);
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        width: length(x, end(a.x, a.width).max(end(b.x, b.width))),
        height: length(y, end(a.y, a.height).max(end(b.y, b.height))),
    }
}
