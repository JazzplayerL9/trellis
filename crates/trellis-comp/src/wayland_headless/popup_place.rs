//! Where a menu opens: where its program wants it, moved so that it stays on the screen.
//!
//! A program says where a popup belongs and what may be done if it does not fit there (open to
//! the other side, move along, shrink). It cannot do that itself, as it does not know where its
//! window is; `xdg_positioner` leaves it to the compositor. A browser's submenus always open to
//! the right, for example, and count on being turned around at the edge of the screen.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! **xdg-shell** (MIT) defines the order: flip, slide, resize. **Smithay** 0.7 (MIT) computes it
//! for a given area; **anvil** (MIT) and **niri** (behaviour only) give it the output.

use smithay::desktop::{PopupKind, find_popup_root_surface, get_popup_toplevel_coords};
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState};

use super::HeadlessWaylandState;

impl HeadlessWaylandState {
    /// The place for `popup`, relative to its parent: on the part of the output that the bar
    /// leaves free, or on all of it above a fullscreen window. Unchanged if it is not known
    /// which window it belongs to.
    pub(super) fn place_popup(
        &self,
        popup: &PopupSurface,
        positioner: PositionerState,
    ) -> Rectangle<i32, Logical> {
        let room = self.room_for_popup(&PopupKind::Xdg(popup.clone()));
        room.map_or_else(
            || positioner.get_geometry(),
            |room| positioner.get_unconstrained_geometry(room),
        )
    }

    /// Where a popup may be, relative to its parent.
    fn room_for_popup(&self, popup: &PopupKind) -> Option<Rectangle<i32, Logical>> {
        let root = find_popup_root_surface(popup).ok()?;
        let tracked = self
            .toplevels
            .values()
            .find(|t| *t.surface.wl_surface() == root)?;
        let (frame, area) = self.core.room_around(tracked.window_id)?;
        let client = self.client_rect(&root, frame);
        // A submenu's parent is a menu, itself somewhere in the window.
        let parent = get_popup_toplevel_coords(popup);
        let size = (
            i32::try_from(area.width).ok()?,
            i32::try_from(area.height).ok()?,
        );
        let at = (area.x - client.x - parent.x, area.y - client.y - parent.y);
        Some(Rectangle::new(at.into(), size.into()))
    }
}
