//! Where a window's client goes inside the rectangle the layout gives the window.
//!
//! The layout, IPC and the animations deal in *frames*: the tile (or floating rectangle)
//! including its border. The client gets the frame minus the border on every side, its
//! *content rectangle*: that is the size it is configured to, where its surfaces are drawn,
//! where its pointer coordinates and menus start, where X11 believes the window is, and what
//! a window capture shows. Nothing of the client is therefore ever under the border.
//!
//! A window that covers the whole output has no border and keeps the full rectangle.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-23
//! **sway** 1.10 (`sway/tree/view.c`, `view_autoconfigure`, MIT) does the same: a container's
//! content is the container minus `border_thickness` on each side, at least one pixel, and a
//! fullscreen view's content is the whole output. Trellis has no per-edge borders.

use smithay::utils::{Logical, Point, Rectangle, Size};
use trellis_proto::Rect;

use super::HeadlessWaylandState;
use crate::look::shape::{grow, intersect, shrink};

/// `frame` without `border` on each side; a tiny frame keeps at least one pixel.
fn inside(frame: Rect, border: u32) -> Rect {
    let most = frame.width.min(frame.height).saturating_sub(1) / 2;
    shrink(frame, border.min(most))
}

/// A [`Rect`] as an X11 configure wants it: at least one pixel in each direction.
pub fn x11_rect(rect: Rect) -> Rectangle<i32, Logical> {
    let side = |v: u32| i32::try_from(v).unwrap_or(1).max(1);
    Rectangle::new(
        Point::from((rect.x, rect.y)),
        Size::from((side(rect.width), side(rect.height))),
    )
}

impl HeadlessWaylandState {
    fn border_px(&self) -> u32 {
        u32::from(self.core.config().theme.border_px)
    }

    /// `true` if `rect` covers the whole output: such a window is drawn plain, without a
    /// border, corners or a shadow.
    pub(super) fn covers_output(&self, rect: Rect) -> bool {
        intersect(rect, self.output_rect()) == Some(self.output_rect())
    }

    /// The client's part of a window at `frame`, logical pixels. See the module docs.
    #[must_use]
    pub fn content_rect(&self, frame: Rect) -> Rect {
        if self.covers_output(frame) {
            frame
        } else {
            inside(frame, self.border_px())
        }
    }

    /// The frame of a window whose client wants to be at `content` (X11 clients ask for
    /// positions and sizes of their own). The inverse of [`Self::content_rect`].
    pub(crate) fn frame_rect(&self, content: Rect) -> Rect {
        if self.covers_output(content) {
            content
        } else {
            grow(content, self.border_px())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_border_is_taken_off_every_side_and_never_everything() {
        let frame = Rect {
            x: -5,
            y: 10,
            width: 100,
            height: 50,
        };
        let content = Rect {
            x: -2,
            y: 13,
            width: 94,
            height: 44,
        };
        assert_eq!(inside(frame, 3), content);
        assert_eq!(grow(content, 3), frame);
        assert_eq!(inside(frame, 0), frame);
        for side in 0..6 {
            let tiny = Rect {
                width: side,
                ..frame
            };
            let left = inside(tiny, 8);
            assert_eq!(left.width.min(1), side.min(1), "{side}: {left:?}");
            assert!(left.width <= side && left.height > 0);
        }
    }
}
