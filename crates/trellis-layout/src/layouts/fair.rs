//! `fair` and `fair_horizontal`: a grid in which every window has about the same room.
//!
//! The rule (Awesome's `fair` layouts, behaviour only):
//! - One window has the whole area. Two stand side by side (`fair`) or one above the other
//!   (`fair_horizontal`).
//! - Else `rows = ceil(sqrt(n))` and `cols = ceil(n / rows)`. `fair` fills column after
//!   column from the top: window `i` is in column `i / rows`. All columns are equally wide. A
//!   full column holds `rows` windows of equal height; the windows of the last column share
//!   its whole height.
//! - `fair_horizontal` is the same with x and y exchanged: row after row, and the windows of
//!   the last row share its whole width.
//! - A window that needs more room gets it from the others of its column, and a column that
//!   needs more from the other columns.

use trellis_proto::{LayoutId, Rect};

use crate::geometry::{Axis, Span, span_for, stack_fitting, stack_within, transposed};
use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, Placement, Tile};

/// The `fair` and `fair_horizontal` layouts; see the [module docs](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fair {
    /// Fill row after row instead of column after column.
    pub horizontal: bool,
}

/// The id of [`Fair`] that fills columns.
pub const FAIR: LayoutId = super::id("fair");
/// The id of [`Fair`] that fills rows.
pub const FAIR_HORIZONTAL: LayoutId = super::id("fair_horizontal");

/// The smallest `r` with `r * r >= n`.
const fn ceil_sqrt(n: usize) -> usize {
    let mut root = 1_usize;
    while root.saturating_mul(root) < n {
        root = root.saturating_add(1);
    }
    root
}

fn by_columns(area: Rect, tiles: &[Tile]) -> Vec<Rect> {
    let rows = match tiles.len() {
        2 => 1,
        count => ceil_sqrt(count).max(1),
    };
    let columns: Vec<&[Tile]> = tiles.chunks(rows).collect();
    let spans: Vec<Span> = columns
        .iter()
        .map(|column| span_for(Axis::Horizontal, *column))
        .collect();
    let equal = vec![1.0; columns.len()];
    stack_within(area, Axis::Horizontal, &equal, &spans)
        .into_iter()
        .zip(columns)
        .flat_map(|(place, tiles)| stack_fitting(place, Axis::Vertical, tiles))
        .collect()
}

impl Layout for Fair {
    fn info(&self) -> Info {
        if self.horizontal {
            Info::new(
                FAIR_HORIZONTAL,
                "Fair horizontal: a grid, row after row",
                "===",
            )
        } else {
            Info::new(FAIR, "Fair: a grid, column after column", "###")
        }
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let rects = if self.horizontal {
            let turned: Vec<Tile> = input.tiles.iter().map(|tile| tile.transposed()).collect();
            by_columns(transposed(input.area), &turned)
                .into_iter()
                .map(transposed)
                .collect()
        } else {
            by_columns(input.area, input.tiles)
        };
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

    const FAIR_V: Fair = Fair { horizontal: false };
    const FAIR_H: Fair = Fair { horizontal: true };

    #[test]
    fn one_and_two_windows() -> Result<(), LayoutError> {
        let params = Params::default();
        assert_eq!(place(&FAIR_V, 1, &params, None)?.rects, [AREA]);
        assert_eq!(place(&FAIR_H, 1, &params, None)?.rects, [AREA]);
        assert_eq!(
            place(&FAIR_V, 2, &params, None)?.rects,
            [rect(0, 0, 500, 600), rect(500, 0, 500, 600)]
        );
        assert_eq!(
            place(&FAIR_H, 2, &params, None)?.rects,
            [rect(0, 0, 1000, 300), rect(0, 300, 1000, 300)]
        );
        Ok(())
    }

    #[test]
    fn the_last_column_or_row_shares_all_of_its_length() -> Result<(), LayoutError> {
        let params = Params::default();
        // Three: two rows, two columns; the last column has one window.
        assert_eq!(
            place(&FAIR_V, 3, &params, None)?.rects,
            [
                rect(0, 0, 500, 300),
                rect(0, 300, 500, 300),
                rect(500, 0, 500, 600)
            ]
        );
        assert_eq!(
            place(&FAIR_H, 3, &params, None)?.rects,
            [
                rect(0, 0, 500, 300),
                rect(500, 0, 500, 300),
                rect(0, 300, 1000, 300)
            ]
        );
        // Five: three rows, two columns of three and two.
        let five = place(&FAIR_V, 5, &params, None)?.rects;
        assert_eq!(five.get(2), Some(&rect(0, 400, 500, 200)));
        assert_eq!(five.get(3), Some(&rect(500, 0, 500, 300)));
        assert_eq!(five.get(4), Some(&rect(500, 300, 500, 300)));
        // Nine: a full three by three.
        let nine = place(&FAIR_H, 9, &params, None)?.rects;
        assert_eq!(nine.get(4), Some(&rect(334, 200, 333, 200)));
        assert_eq!(
            (ceil_sqrt(0), ceil_sqrt(1), ceil_sqrt(4), ceil_sqrt(5)),
            (1, 1, 2, 3)
        );
        Ok(())
    }
}
