//! `dwindle` and `spiral`: every window takes half of what the one before left.
//!
//! The rule (Awesome's `spiral` layouts, behaviour only). Keep a rectangle `rest`, at first the
//! area. For window `i`:
//! - the last window takes all of `rest`;
//! - otherwise `rest` is cut in two, for even `i` into left and right, for odd `i` into top and
//!   bottom. The window takes one part and `rest` becomes the other.
//! - `dwindle`: the window always takes the left or the top part, so the windows shrink
//!   toward the bottom right corner.
//! - `spiral`: the part taken goes round: left, top, right, bottom, and again. The windows
//!   wind inward clockwise.
//! - The first cut is at `master_share`, every later one at one half; or where it leaves the
//!   window and those after it their least sizes, if that is possible.

use trellis_proto::LayoutId;

use crate::geometry::{Axis, Span, first_within, share_px, span_for, split};
use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, MasterAt, Placement, Tile};

/// The `dwindle` and `spiral` layouts; see the [module docs](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spiral {
    /// Wind inward instead of shrinking toward one corner.
    pub winding: bool,
}

/// The id of [`Spiral`] that shrinks toward the bottom right.
pub const DWINDLE: LayoutId = super::id("dwindle");
/// The id of [`Spiral`] that winds inward.
pub const SPIRAL: LayoutId = super::id("spiral");

impl Layout for Spiral {
    fn info(&self) -> Info {
        if self.winding {
            Info::new(SPIRAL, "Spiral: halves winding inward", "[@]").with_master(MasterAt::Left)
        } else {
            Info::new(DWINDLE, "Dwindle: halves toward the corner", "[\\]")
                .with_master(MasterAt::Left)
        }
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let count = input.tiles.len();
        let own = |tile: &Tile, axis: Axis| {
            let span = span_for(axis, [tile]);
            Span {
                least: span.least.max(1),
                ..span
            }
        };
        // For each window, the width and height that it and all that follow can have together.
        let mut needs = vec![(Span::default(), Span::default()); count];
        let mut after: Option<(Span, Span)> = None;
        for (index, (tile, need)) in input.tiles.iter().zip(&mut needs).enumerate().rev() {
            let (width, height) = (own(tile, Axis::Horizontal), own(tile, Axis::Vertical));
            let both = match after {
                None => (width, height),
                Some(after) if index % 2 == 0 => (width.then(after.0), height.beside(after.1)),
                Some(after) => (width.beside(after.0), height.then(after.1)),
            };
            after = Some(both);
            *need = both;
        }
        let mut later = needs.into_iter().skip(1);
        let mut rest = input.area;
        let mut rects = Vec::with_capacity(count);
        for (index, tile) in input.tiles.iter().enumerate() {
            if index.saturating_add(1) == count {
                rects.push(rest);
                break;
            }
            let share = if index == 0 {
                input.params.master_share
            } else {
                0.5
            };
            let axis = if index % 2 == 0 {
                Axis::Horizontal
            } else {
                Axis::Vertical
            };
            let need = later.next().unwrap_or_default();
            let (length, need) = match axis {
                Axis::Horizontal => (rest.width, need.0),
                Axis::Vertical => (rest.height, need.1),
            };
            let taken = first_within(length, share_px(length, share), own(tile, axis), need);
            // The window takes the far part on the third and fourth step of a winding round.
            let far = self.winding && index % 4 >= 2;
            let (window, other) = if far {
                let (other, window) = split(rest, axis, length.saturating_sub(taken));
                (window, other)
            } else {
                split(rest, axis, taken)
            };
            // A rest too small to cut: the windows that follow share the last pixel.
            if other.width == 0 || other.height == 0 {
                rects.push(rest);
            } else {
                rects.push(window);
                rest = other;
            }
        }
        Ok(Placement {
            rects,
            ..Placement::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::testing::{AREA, place, rect};
    use crate::types::Params;

    const DWINDLING: Spiral = Spiral { winding: false };
    const WINDING: Spiral = Spiral { winding: true };

    #[test]
    fn dwindle_shrinks_toward_the_bottom_right() -> Result<(), LayoutError> {
        let params = Params {
            master_share: 0.6,
            ..Params::default()
        };
        assert_eq!(place(&DWINDLING, 1, &params, None)?.rects, [AREA]);
        assert_eq!(
            place(&DWINDLING, 5, &params, None)?.rects,
            [
                rect(0, 0, 600, 600),
                rect(600, 0, 400, 300),
                rect(600, 300, 200, 300),
                rect(800, 300, 200, 150),
                rect(800, 450, 200, 150),
            ]
        );
        Ok(())
    }

    #[test]
    fn spiral_winds_clockwise() -> Result<(), LayoutError> {
        let params = Params {
            master_share: 0.6,
            ..Params::default()
        };
        assert_eq!(
            place(&WINDING, 6, &params, None)?.rects,
            [
                rect(0, 0, 600, 600),     // left
                rect(600, 0, 400, 300),   // top
                rect(800, 300, 200, 300), // right
                rect(600, 450, 200, 150), // bottom
                rect(600, 300, 100, 150), // left again
                rect(700, 300, 100, 150),
            ]
        );
        // The first two steps are the same in both.
        assert_eq!(
            place(&WINDING, 3, &params, None)?.rects,
            place(&DWINDLING, 3, &params, None)?.rects
        );
        Ok(())
    }
}
