//! What a client wants the pointer to look like.
//!
//! A client names a shape (`wp_cursor_shape_v1`) or hides the pointer (games, terminals while
//! typing). One that draws its own image gets the arrow: the images are the compositor's own,
//! see [`crate::cursor`].
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`)
//! **cursor-shape-v1** (MIT): the names are those of CSS, and a compositor shows what comes
//! nearest for one it does not have. **Smithay** 0.7 (MIT) checks that the client has the
//! pointer.

use smithay::delegate_cursor_shape;
use smithay::input::pointer::{CursorIcon, CursorImageStatus};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use super::HeadlessWaylandState;
use crate::cursor::CursorShape;

/// The image that says most nearly what `icon` does.
const fn nearest(icon: CursorIcon) -> CursorShape {
    match icon {
        CursorIcon::Text | CursorIcon::VerticalText => CursorShape::Text,
        CursorIcon::Pointer => CursorShape::Hand,
        CursorIcon::Crosshair | CursorIcon::Cell => CursorShape::Crosshair,
        CursorIcon::NoDrop | CursorIcon::NotAllowed => CursorShape::NotAllowed,
        CursorIcon::Wait | CursorIcon::Progress => CursorShape::Wait,
        CursorIcon::Move
        | CursorIcon::Grab
        | CursorIcon::Grabbing
        | CursorIcon::AllScroll
        | CursorIcon::AllResize => CursorShape::Move,
        CursorIcon::EResize
        | CursorIcon::WResize
        | CursorIcon::EwResize
        | CursorIcon::ColResize => CursorShape::ResizeEw,
        CursorIcon::NResize
        | CursorIcon::SResize
        | CursorIcon::NsResize
        | CursorIcon::RowResize => CursorShape::ResizeNs,
        CursorIcon::NwResize | CursorIcon::SeResize | CursorIcon::NwseResize => {
            CursorShape::ResizeNwse
        }
        CursorIcon::NeResize | CursorIcon::SwResize | CursorIcon::NeswResize => {
            CursorShape::ResizeNesw
        }
        _ => CursorShape::Arrow,
    }
}

impl HeadlessWaylandState {
    /// The client under the pointer chose an image.
    pub(super) fn set_client_cursor(&mut self, image: &CursorImageStatus) {
        self.client_cursor = match image {
            CursorImageStatus::Hidden => CursorShape::Hidden,
            CursorImageStatus::Named(icon) => nearest(*icon),
            CursorImageStatus::Surface(_) => CursorShape::Arrow,
        };
        self.redraw_hints.cursor = true;
    }

    /// The pointer is about to be on `next`: what another client chose is over, or a game that
    /// hides the pointer would leave the next window without one.
    pub(super) fn reset_client_cursor(&mut self, next: Option<&WlSurface>) {
        if self.client_cursor != CursorShape::default()
            && self.pointer.current_focus().as_ref() != next
        {
            self.client_cursor = CursorShape::default();
            self.redraw_hints.cursor = true;
        }
    }

    /// The image for the pointer.
    #[must_use]
    pub fn cursor_shape(&self) -> CursorShape {
        self.drag_cursor().unwrap_or_else(|| {
            // Freed from a game, it has to be visible even if the game hides it.
            if self.client_cursor == CursorShape::Hidden && self.pointer_was_freed() {
                CursorShape::Arrow
            } else {
                self.client_cursor
            }
        })
    }
}

impl smithay::wayland::tablet_manager::TabletSeatHandler for HeadlessWaylandState {}
delegate_cursor_shape!(HeadlessWaylandState);
