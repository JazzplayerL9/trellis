//! `columns` and `rows`: all windows side by side, or one above the other.
//!
//! The rule (Hyprland's example layout `columns`, BSD-3; no code copied): the width, or for
//! `rows` the height, is shared among all windows by weight.

use trellis_proto::LayoutId;

use crate::geometry::{Axis, stack};
use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, Placement};

/// The `columns` and `rows` layouts; see the [module docs](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lines {
    /// One above the other instead of side by side.
    pub rows: bool,
}

/// The id of [`Lines`] side by side.
pub const COLUMNS: LayoutId = super::id("columns");
/// The id of [`Lines`] one above the other.
pub const ROWS: LayoutId = super::id("rows");

impl Layout for Lines {
    fn info(&self) -> Info {
        if self.rows {
            Info::new(ROWS, "Rows: one above the other", "=-=").with_shares(Axis::Vertical)
        } else {
            Info::new(COLUMNS, "Columns: side by side", "|||").with_shares(Axis::Horizontal)
        }
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let weights: Vec<f32> = input.tiles.iter().map(|tile| tile.weight).collect();
        let axis = if self.rows {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        Ok(Placement {
            rects: stack(input.area, axis, &weights),
            ..Placement::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::testing::{place, rect};
    use crate::types::Params;

    #[test]
    fn windows_share_one_direction() -> Result<(), LayoutError> {
        let params = Params::default();
        assert_eq!(
            place(&Lines { rows: false }, 4, &params, None)?.rects,
            [
                rect(0, 0, 250, 600),
                rect(250, 0, 250, 600),
                rect(500, 0, 250, 600),
                rect(750, 0, 250, 600)
            ]
        );
        assert_eq!(
            place(&Lines { rows: true }, 3, &params, None)?.rects,
            [
                rect(0, 0, 1000, 200),
                rect(0, 200, 1000, 200),
                rect(0, 400, 1000, 200)
            ]
        );
        Ok(())
    }
}
