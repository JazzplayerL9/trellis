//! What a client wants the pointer to look like.
//!
//! Hiding it is honoured (games, terminals while typing). A client that draws its own image
//! gets the arrow: the images are the compositor's own, see [`crate::cursor`].

use smithay::input::pointer::CursorImageStatus;

use super::HeadlessWaylandState;
use crate::cursor::CursorShape;

impl HeadlessWaylandState {
    /// The client under the pointer chose an image, or Smithay went back to the default because
    /// the pointer left it.
    pub(super) const fn set_client_cursor(&mut self, image: &CursorImageStatus) {
        self.client_cursor = match image {
            CursorImageStatus::Hidden => CursorShape::Hidden,
            CursorImageStatus::Named(_) | CursorImageStatus::Surface(_) => CursorShape::Arrow,
        };
        self.redraw_hints.cursor = true;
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
