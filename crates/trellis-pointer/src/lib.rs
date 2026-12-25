//! What a window manager has to work out while the pointer moves or resizes a window.
//!
//! Only numbers go in and come out: no display server, no toolkit, no clock and no state of
//! Trellis. A compositor, an X11 window manager or a test can use it alone; the only
//! dependency is `trellis-proto`, for its [`Rect`](trellis_proto::Rect).
//!
//! - [`edges`]: which edges a resize moves, from a protocol value or from where the pointer is.
//! - [`drag`]: the rectangle of a window being moved or resized, with [`SizeLimits`], and the
//!   ratio of a split being dragged.
//! - [`snap`]: sticking to the edges of an area.
//! - [`region`]: keeping the pointer inside a region, for games and drawing programs.
//!
//! `cargo run -p trellis-pointer --example drag` shows a move and a resize as text.
//!
//! ```
//! use trellis_pointer::{Edges, Resize, SizeLimits};
//! use trellis_proto::Rect;
//!
//! let window = Rect { x: 100, y: 100, width: 400, height: 300 };
//! // The pointer is near the top-left corner, so that corner is dragged.
//! let edges = Edges::nearest(window, 110.0, 105.0);
//! let resize = Resize::new(window, edges, (110.0, 105.0), SizeLimits::default());
//! // 50 px to the left: wider, and the right edge stays where it was.
//! let now = resize.at((60.0, 105.0));
//! assert_eq!((now.x, now.width), (50, 450));
//! ```
//!
//! # Research
//! Read 2026-12-25 to see how others behave; no code was copied. **sway** (MIT,
//! `seatop_move_floating.c`, `seatop_resize_floating.c`) computes a resize from the values at its
//! start, limits the size first and then derives the position, so the opposite edge never
//! moves. **anvil** (Smithay's example, MIT) does the same with limits of `0` meaning none.
//! **wlroots** (`wlr_region_confine`, MIT) stops a confined pointer at the border and lets it slide.
//! **dwl** (GPL, behaviour only) snaps a moved window to the edges of the usable area.

pub mod drag;
pub mod edges;
pub mod region;
pub mod snap;

pub use drag::{Move, Resize, SizeLimits, split_ratio};
pub use edges::Edges;
pub use region::{Region, confine};
pub use snap::snap_to_area;

/// Rounds to whole pixels; anything not a number is 0, and huge values stop at the ends.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a float cast saturates and maps NaN to 0, which is what is wanted"
)]
pub(crate) const fn to_px(value: f64) -> i32 {
    value.round() as i32
}

/// A length as a coordinate.
pub(crate) fn len(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}
