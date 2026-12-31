//! `corner_nw`, `corner_ne`, `corner_sw`, `corner_se`: the master in a corner, the others in a
//! column beside it and a row above or below it.
//!
//! The rule (Awesome's `corner` layouts, behaviour only; the strips are counted here as they
//! really are filled):
//! - The first window is the master: `master_share` of the width and of the height, in the
//!   named corner.
//! - The others alternate between two strips: the 2nd, 4th, ... window go to the **column**
//!   beside the master, the 3rd, 5th, ... to the **row** under or over it.
//! - One strip is the long one and also covers the corner opposite the master. By default the
//!   column is long (the whole height) and the row is as wide as the master. With the option
//!   `long = "row"` the row has the whole width and the column the master's height.
//! - Column windows share its height equally, row windows share its width equally.
//!   A window that needs more room gets it, if there is enough.
//! - Two windows: the master has the whole height and the other is the column. One window has
//!   the whole area, or with [`Fill::Keep`] the master's width in the middle.

use trellis_proto::{LayoutId, Rect};

use crate::geometry::{
    Axis, Span, centered, first_within, least_for_all, mirrored_x, mirrored_y, share_px, span_for,
    split_both, stack_fitting,
};
use crate::registry::Layout;
use crate::types::{Fill, Info, Input, LayoutError, MasterAt, Placement, Tile};

/// The corner the master is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Corner {
    /// Top left.
    NorthWest,
    /// Top right.
    NorthEast,
    /// Bottom left.
    SouthWest,
    /// Bottom right.
    SouthEast,
}

/// The four corner layouts; see the [module docs](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CornerLayout(pub Corner);

/// The id of the layout with the master at the top left.
pub const CORNER_NW: LayoutId = super::id("corner_nw");
/// The id of the layout with the master at the top right.
pub const CORNER_NE: LayoutId = super::id("corner_ne");
/// The id of the layout with the master at the bottom left.
pub const CORNER_SW: LayoutId = super::id("corner_sw");
/// The id of the layout with the master at the bottom right.
pub const CORNER_SE: LayoutId = super::id("corner_se");

/// Arranges with the master at the top left.
fn north_west(input: &Input<'_>) -> Vec<Rect> {
    let area = input.area;
    let count = input.tiles.len();
    let long_row = input.params.option_text("long") == Some("row");
    let master = input.tiles.get(..1).unwrap_or_default();
    let beside: Vec<&Tile> = input.tiles.iter().skip(1).step_by(2).collect();
    let under: Vec<&Tile> = input.tiles.iter().skip(2).step_by(2).collect();
    let across = Axis::Horizontal;
    let down = Axis::Vertical;
    // The short strip is as long as the master, so its windows have to fit there too.
    let (wide, tall) = if long_row {
        (0, least_for_all(down, beside.iter().copied()))
    } else {
        (least_for_all(across, under.iter().copied()), 0)
    };
    // With a strip below, a narrower master would make that narrower too.
    let limits = |span: Span, least: u32| Span {
        least: span.least.max(least),
        most: if count == 2 { span.most } else { 0 },
    };
    let master_width = first_within(
        area.width,
        share_px(area.width, input.params.master_share),
        limits(span_for(across, master), wide),
        limits(span_for(across, beside.iter().copied()), 0),
    );
    match count {
        0 => return Vec::new(),
        1 if input.params.fill == Fill::Keep => {
            return vec![centered(area, master_width, area.height)];
        }
        1 => return vec![area],
        2 => {
            let (master, column) = split_both(area, Axis::Horizontal, master_width);
            return vec![master, column];
        }
        _ => {}
    }
    let master_height = first_within(
        area.height,
        share_px(area.height, input.params.master_share),
        limits(span_for(down, master), tall),
        limits(span_for(down, under.iter().copied()), 0),
    );
    let (left, right) = split_both(area, Axis::Horizontal, master_width);
    let (master, column, row) = if long_row {
        let (top, row) = split_both(area, Axis::Vertical, master_height);
        let (master, column) = split_both(top, Axis::Horizontal, master_width);
        (master, column, row)
    } else {
        let (master, row) = split_both(left, Axis::Vertical, master_height);
        (master, right, row)
    };
    let others = count.saturating_sub(1);
    let mut columns = stack_fitting(column, down, beside).into_iter();
    let mut rows = stack_fitting(row, across, under).into_iter();
    let mut rects = vec![master];
    for index in 0..others {
        let next = if index % 2 == 0 {
            columns.next()
        } else {
            rows.next()
        };
        rects.push(next.unwrap_or(area));
    }
    rects
}

impl Layout for CornerLayout {
    fn info(&self) -> Info {
        match self.0 {
            Corner::NorthWest => Info::new(
                CORNER_NW,
                "Corner top left: the others beside and below",
                "[`]",
            )
            .with_master(MasterAt::Left),
            Corner::NorthEast => Info::new(
                CORNER_NE,
                "Corner top right: the others beside and below",
                "[']",
            )
            .with_master(MasterAt::Right),
            Corner::SouthWest => Info::new(
                CORNER_SW,
                "Corner bottom left: the others beside and above",
                "[,]",
            )
            .with_master(MasterAt::Left),
            Corner::SouthEast => Info::new(
                CORNER_SE,
                "Corner bottom right: the others beside and above",
                "[.]",
            )
            .with_master(MasterAt::Right),
        }
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let (east, south) = match self.0 {
            Corner::NorthWest => (false, false),
            Corner::NorthEast => (true, false),
            Corner::SouthWest => (false, true),
            Corner::SouthEast => (true, true),
        };
        let rects = north_west(input)
            .into_iter()
            .map(|rect| {
                if east {
                    mirrored_x(rect, input.area)
                } else {
                    rect
                }
            })
            .map(|rect| {
                if south {
                    mirrored_y(rect, input.area)
                } else {
                    rect
                }
            })
            .collect();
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
    use crate::types::{Params, Value};

    const NW: CornerLayout = CornerLayout(Corner::NorthWest);

    fn half() -> Params {
        Params {
            master_share: 0.6,
            ..Params::default()
        }
    }

    #[test]
    fn few_windows() -> Result<(), LayoutError> {
        assert_eq!(place(&NW, 1, &half(), None)?.rects, [AREA]);
        let keep = Params {
            fill: Fill::Keep,
            ..half()
        };
        assert_eq!(place(&NW, 1, &keep, None)?.rects, [rect(200, 0, 600, 600)]);
        assert_eq!(
            place(&NW, 2, &half(), None)?.rects,
            [rect(0, 0, 600, 600), rect(600, 0, 400, 600)]
        );
        Ok(())
    }

    #[test]
    fn the_column_is_long_unless_the_row_is_asked_for() -> Result<(), LayoutError> {
        assert_eq!(
            place(&NW, 5, &half(), None)?.rects,
            [
                rect(0, 0, 600, 360),
                rect(600, 0, 400, 300),   // column
                rect(0, 360, 300, 240),   // row
                rect(600, 300, 400, 300), // column
                rect(300, 360, 300, 240), // row
            ]
        );
        let mut long_row = half();
        long_row
            .options
            .insert("long".to_owned(), Value::Text("row".to_owned()));
        assert_eq!(
            place(&NW, 4, &long_row, None)?.rects,
            [
                rect(0, 0, 600, 360),
                rect(600, 0, 400, 180),
                rect(0, 360, 1000, 240),
                rect(600, 180, 400, 180),
            ]
        );
        // Three windows: one in each strip.
        assert_eq!(
            place(&NW, 3, &half(), None)?.rects,
            [
                rect(0, 0, 600, 360),
                rect(600, 0, 400, 600),
                rect(0, 360, 600, 240)
            ]
        );
        Ok(())
    }

    #[test]
    fn the_other_corners_are_mirror_images() -> Result<(), LayoutError> {
        let master = |corner| -> Result<Option<Rect>, LayoutError> {
            Ok(place(&CornerLayout(corner), 4, &half(), None)?
                .rects
                .first()
                .copied())
        };
        assert_eq!(master(Corner::NorthWest)?, Some(rect(0, 0, 600, 360)));
        assert_eq!(master(Corner::NorthEast)?, Some(rect(400, 0, 600, 360)));
        assert_eq!(master(Corner::SouthWest)?, Some(rect(0, 240, 600, 360)));
        assert_eq!(master(Corner::SouthEast)?, Some(rect(400, 240, 600, 360)));
        let se = place(&CornerLayout(Corner::SouthEast), 3, &half(), None)?.rects;
        assert_eq!(se.get(1), Some(&rect(0, 0, 400, 600)), "the column");
        assert_eq!(se.get(2), Some(&rect(400, 0, 600, 240)), "the row");
        Ok(())
    }
}
