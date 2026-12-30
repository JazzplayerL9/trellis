//! The one stacking order of windows, for drawing and for finding the window under the pointer:
//! what is drawn on top also receives the click.
//!
//! Tiles are at the bottom, Wayland ones below X11 ones, in the order of the layout; a tile the
//! layout wants on top ([`crate::CompositorCore::is_top_tile`], the focused window in `monocle`)
//! is above the other tiles. Floating
//! windows follow in the order of [`crate::CompositorCore::stack_position`], whatever protocol
//! they speak. A dialog is never below the window it belongs to, so raising an application's
//! main window brings its dialogs along.

use smithay::reexports::wayland_server::Resource as _;
use trellis_proto::{WindowSummary, WmState};

use super::HeadlessWaylandState;

/// How many dialogs of dialogs are followed; also ends a circle of parents.
const MAX_DEPTH: usize = 8;

impl HeadlessWaylandState {
    /// The windows of `wm` from bottom to top.
    pub(super) fn stacked<'a>(&self, wm: &'a WmState) -> Vec<&'a WindowSummary> {
        let mut windows: Vec<&WindowSummary> = wm.windows.iter().collect();
        // Stable: tiles of one kind keep the order of the layout.
        windows.sort_by_cached_key(|window| {
            if window.floating {
                let (highest, depth) = self.place_in_family(window.id);
                (true, highest, depth, self.core.stack_position(window.id))
            } else {
                let is_x11 = !self.toplevels.values().any(|t| t.window_id == window.id);
                let top = self.core.is_top_tile(window.id);
                (false, usize::from(top), usize::from(is_x11), 0)
            }
        });
        windows
    }

    /// The highest position among window `id` and the windows it belongs to, and how many of
    /// those there are.
    fn place_in_family(&self, id: u64) -> (usize, usize) {
        let mut highest = self.core.stack_position(id);
        let mut depth = 0_usize;
        let mut current = id;
        while depth < MAX_DEPTH
            && let Some(parent) = self.parent_window(current)
        {
            highest = highest.max(self.core.stack_position(parent));
            depth = depth.saturating_add(1);
            current = parent;
        }
        (highest, depth)
    }

    /// The window that `id` is a dialog of, by its own account.
    pub(super) fn parent_window(&self, id: u64) -> Option<u64> {
        if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == id) {
            let parent = tracked.surface.parent()?;
            return self.toplevels.get(&parent.id()).map(|t| t.window_id);
        }
        let x11 = self
            .x11_windows
            .values()
            .find(|x| x.window_id == Some(id))?;
        let parent = x11.surface.is_transient_for()?;
        self.x11_windows
            .values()
            .find(|x| x.surface.window_id() == parent)?
            .window_id
    }
}
