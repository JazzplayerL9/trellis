//! `tile`, `tile_left`, `tile_bottom`, `tile_top`: master windows in a block on one side, the
//! others beside it.
//!
//! The rule (`dwm` and `dwl`'s tile; Awesome's `tile` for the columns, the fill policy and a
//! master count of zero; written down from how they behave, no code of theirs):
//!
//! With `n` windows, `k = min(master_count, n)` are masters and `r = n - k` are the others.
//! - The masters stand one above the other in a block on the left. The block is
//!   `master_share` of the width while there are others. Without others it is the whole width
//!   ([`Fill::Expand`]) or keeps its usual width in the middle ([`Fill::Keep`]). With `k = 0`
//!   there is no block.
//! - The others get the rest of the width in `min(column_count, r)` columns of equal width.
//!   Windows go to the columns in order; of the `q` columns still to fill, the next takes
//!   `left / q` windows rounded down, so the last columns get the extra ones.
//! - Inside the block and inside a column the height is shared by weight.
//! - The block and every column are as wide as the widest least size in them, if there is room.
//!
//! That is `tile`, whose **others** are on the right. The name says where the others are, as
//! in Awesome: `tile_left` is its mirror image, and `tile_bottom` and `tile_top` exchange x and
//! y, so the masters stand side by side above or below rows of others.

use trellis_proto::{LayoutId, Rect};

use crate::geometry::{
    Axis, centered, least_for, mirrored_x, mirrored_y, share_px, split, split_both, stack_at_least,
    stack_tiles, transposed,
};
use crate::registry::Layout;
use crate::types::{Fill, Info, Input, LayoutError, MasterAt, Placement, Tile};

/// The side of the area the others are on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Side {
    /// Masters on the left, others on the right: `tile`.
    #[default]
    Right,
    /// Masters on the right: `tile_left`.
    Left,
    /// Masters at the top: `tile_bottom`.
    Bottom,
    /// Masters at the bottom: `tile_top`.
    Top,
}

/// The four `tile` layouts; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MasterStack(pub Side);

/// The id of [`MasterStack`] with the others on the left.
pub const TILE_LEFT: LayoutId = super::id("tile_left");
/// The id of [`MasterStack`] with the others at the bottom.
pub const TILE_BOTTOM: LayoutId = super::id("tile_bottom");
/// The id of [`MasterStack`] with the others at the top.
pub const TILE_TOP: LayoutId = super::id("tile_top");

/// Arranges with the masters on the left of `area`.
#[must_use]
pub fn masters_left(area: Rect, input: &Input<'_>) -> Vec<Rect> {
    let tiles = input.tiles;
    let count = tiles.len();
    let masters = usize::from(input.params.master_count).min(count);
    let others = count.saturating_sub(masters);
    let (master_tiles, other_tiles) = tiles.split_at(masters);
    let columns = usize::from(input.params.column_count).clamp(1, others.max(1));
    let mut left = other_tiles;
    let columns: Vec<&[Tile]> = (0..columns)
        .map(|index| {
            let still_to_fill = columns.saturating_sub(index).max(1);
            let (here, later) = left.split_at(left.len() / still_to_fill);
            left = later;
            here
        })
        .collect();
    let least: Vec<u32> = columns
        .iter()
        .map(|column| least_for(Axis::Horizontal, *column))
        .collect();

    let block_width = share_px(area.width, input.params.master_share);
    let (block, rest) = if masters == 0 {
        split(area, Axis::Horizontal, 0)
    } else if others > 0 {
        let highest = least.iter().copied().fold(area.width, u32::saturating_sub);
        let lowest = least_for(Axis::Horizontal, master_tiles);
        let fits = lowest <= highest && highest > 0;
        let block_width = if fits {
            block_width.clamp(lowest, highest)
        } else {
            block_width
        };
        split_both(area, Axis::Horizontal, block_width)
    } else if input.params.fill == Fill::Keep {
        let least = least_for(Axis::Horizontal, master_tiles);
        (centered(area, block_width.max(least), area.height), area)
    } else {
        (area, area)
    };

    let mut rects = stack_tiles(block, Axis::Vertical, master_tiles);
    let equal = vec![1.0; columns.len()];
    let places = stack_at_least(rest, Axis::Horizontal, &equal, &least);
    for (place, tiles) in places.into_iter().zip(columns) {
        rects.extend(stack_tiles(place, Axis::Vertical, tiles));
    }
    rects
}

/// [`masters_left`] with x and y exchanged: the masters at the top.
fn masters_top(input: &Input<'_>) -> Vec<Rect> {
    let turned: Vec<Tile> = input
        .tiles
        .iter()
        .map(|tile| Tile {
            min: (tile.min.1, tile.min.0),
            max: (tile.max.1, tile.max.0),
            ..*tile
        })
        .collect();
    let area = transposed(input.area);
    let turned = Input {
        area,
        tiles: &turned,
        ..*input
    };
    masters_left(area, &turned)
        .into_iter()
        .map(transposed)
        .collect()
}

impl Layout for MasterStack {
    fn info(&self) -> Info {
        let (id, name, symbol, master, shares) = match self.0 {
            Side::Right => (
                LayoutId::TILE,
                "Tile: master on the left",
                "[]=",
                MasterAt::Left,
                Axis::Vertical,
            ),
            Side::Left => (
                TILE_LEFT,
                "Tile left: master on the right",
                "=[]",
                MasterAt::Right,
                Axis::Vertical,
            ),
            Side::Bottom => (
                TILE_BOTTOM,
                "Tile bottom: master at the top",
                "TTT",
                MasterAt::Top,
                Axis::Horizontal,
            ),
            Side::Top => (
                TILE_TOP,
                "Tile top: master at the bottom",
                "LLL",
                MasterAt::Bottom,
                Axis::Horizontal,
            ),
        };
        Info::new(id, name, symbol)
            .with_master(master)
            .with_shares(shares)
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let area = input.area;
        let rects = match self.0 {
            Side::Right => masters_left(area, input),
            Side::Left => masters_left(area, input)
                .into_iter()
                .map(|rect| mirrored_x(rect, area))
                .collect(),
            Side::Bottom => masters_top(input),
            Side::Top => masters_top(input)
                .into_iter()
                .map(|rect| mirrored_y(rect, area))
                .collect(),
        };
        Ok(Placement {
            rects,
            top: None,
            memory: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Memory, Params};

    const AREA: Rect = Rect {
        x: 0,
        y: 0,
        width: 1000,
        height: 600,
    };

    fn arrange(count: u64, params: &Params) -> Result<Vec<Rect>, LayoutError> {
        let tiles: Vec<Tile> = (0..count).map(Tile::new).collect();
        let memory = Memory::default();
        let placed = MasterStack::default().arrange(&Input {
            area: AREA,
            output: AREA,
            tiles: &tiles,
            focused: None,
            params,
            memory: &memory,
        })?;
        assert_eq!(placed.top, None);
        Ok(placed.rects)
    }

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn one_master_and_a_stack() -> Result<(), LayoutError> {
        let params = Params::default();
        assert_eq!(arrange(0, &params)?, []);
        assert_eq!(arrange(1, &params)?, [AREA]);
        assert_eq!(
            arrange(2, &params)?,
            [rect(0, 0, 550, 600), rect(550, 0, 450, 600)]
        );
        assert_eq!(
            arrange(4, &params)?,
            [
                rect(0, 0, 550, 600),
                rect(550, 0, 450, 200),
                rect(550, 200, 450, 200),
                rect(550, 400, 450, 200),
            ]
        );
        Ok(())
    }

    #[test]
    fn several_masters_share_the_block() -> Result<(), LayoutError> {
        let params = Params {
            master_count: 2,
            master_share: 0.5,
            ..Params::default()
        };
        assert_eq!(
            arrange(2, &params)?,
            [rect(0, 0, 1000, 300), rect(0, 300, 1000, 300)],
            "no others: the masters have the whole width"
        );
        assert_eq!(
            arrange(3, &params)?,
            [
                rect(0, 0, 500, 300),
                rect(0, 300, 500, 300),
                rect(500, 0, 500, 600)
            ]
        );
        Ok(())
    }

    #[test]
    fn no_master_gives_the_others_the_whole_width() -> Result<(), LayoutError> {
        let params = Params {
            master_count: 0,
            ..Params::default()
        };
        assert_eq!(arrange(1, &params)?, [AREA]);
        assert_eq!(
            arrange(3, &params)?,
            [
                rect(0, 0, 1000, 200),
                rect(0, 200, 1000, 200),
                rect(0, 400, 1000, 200)
            ]
        );
        let two_columns = Params {
            master_count: 0,
            column_count: 2,
            ..Params::default()
        };
        assert_eq!(
            arrange(2, &two_columns)?,
            [rect(0, 0, 500, 600), rect(500, 0, 500, 600)]
        );
        Ok(())
    }

    #[test]
    fn the_others_fill_columns_in_order_and_the_last_get_the_extra() -> Result<(), LayoutError> {
        let params = Params {
            column_count: 2,
            master_share: 0.4,
            ..Params::default()
        };
        // Three others in two columns: one in the first, two in the second.
        assert_eq!(
            arrange(4, &params)?,
            [
                rect(0, 0, 400, 600),
                rect(400, 0, 300, 600),
                rect(700, 0, 300, 300),
                rect(700, 300, 300, 300),
            ]
        );
        // Fewer others than columns: as many columns as others.
        assert_eq!(
            arrange(2, &params)?,
            [rect(0, 0, 400, 600), rect(400, 0, 600, 600)]
        );
        let three = Params {
            column_count: 3,
            master_share: 0.4,
            ..Params::default()
        };
        // Seven others in three columns: 2, 2, 3.
        let rects = arrange(8, &three)?;
        let in_column = |x: i32| rects.iter().filter(|r| r.x == x).count();
        assert_eq!((in_column(400), in_column(600), in_column(800)), (2, 2, 3));
        assert_eq!(rects.get(1), Some(&rect(400, 0, 200, 300)));
        assert_eq!(rects.get(7), Some(&rect(800, 400, 200, 200)));
        Ok(())
    }

    #[test]
    fn keeping_the_size_centres_masters_that_are_alone() -> Result<(), LayoutError> {
        let keep = Params {
            fill: Fill::Keep,
            master_share: 0.6,
            master_count: 2,
            ..Params::default()
        };
        assert_eq!(arrange(1, &keep)?, [rect(200, 0, 600, 600)]);
        assert_eq!(
            arrange(2, &keep)?,
            [rect(200, 0, 600, 300), rect(200, 300, 600, 300)]
        );
        // With others beside them there is nothing to keep free.
        assert_eq!(
            arrange(3, &keep)?,
            [
                rect(0, 0, 600, 300),
                rect(0, 300, 600, 300),
                rect(600, 0, 400, 600)
            ]
        );
        // And without masters the others still take everything.
        let none = Params {
            master_count: 0,
            ..keep
        };
        assert_eq!(arrange(1, &none)?, [AREA]);
        Ok(())
    }

    #[test]
    fn weights_share_the_height_inside_a_column() -> Result<(), LayoutError> {
        let mut tiles: Vec<Tile> = (0..3).map(Tile::new).collect();
        if let Some(last) = tiles.last_mut() {
            last.weight = 2.0;
        }
        let (params, memory) = (Params::default(), Memory::default());
        let placed = MasterStack::default().arrange(&Input {
            area: AREA,
            output: AREA,
            tiles: &tiles,
            focused: None,
            params: &params,
            memory: &memory,
        })?;
        assert_eq!(
            placed.rects,
            [
                rect(0, 0, 550, 600),
                rect(550, 0, 450, 200),
                rect(550, 200, 450, 400)
            ]
        );
        Ok(())
    }

    #[test]
    fn the_other_sides_are_mirrored_and_turned() -> Result<(), LayoutError> {
        let params = Params {
            master_share: 0.6,
            ..Params::default()
        };
        let side = |side| crate::layouts::testing::place(&MasterStack(side), 3, &params, None);
        assert_eq!(
            side(Side::Left)?.rects,
            [
                rect(400, 0, 600, 600),
                rect(0, 0, 400, 300),
                rect(0, 300, 400, 300)
            ]
        );
        assert_eq!(
            side(Side::Bottom)?.rects,
            [
                rect(0, 0, 1000, 360),
                rect(0, 360, 500, 240),
                rect(500, 360, 500, 240)
            ]
        );
        assert_eq!(
            side(Side::Top)?.rects,
            [
                rect(0, 240, 1000, 360),
                rect(0, 0, 500, 240),
                rect(500, 0, 500, 240)
            ]
        );
        Ok(())
    }
}
