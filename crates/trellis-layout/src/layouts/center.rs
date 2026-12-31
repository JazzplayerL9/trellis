//! `center`: the master block in the middle, the others on both sides.
//!
//! The rule (Hyprland's master layout with the `center` orientation, BSD-3; written from how
//! it behaves, no code copied):
//! - With fewer others than the option `min_others` (default 2) it is `tile`.
//! - Else the master block is `master_share` of the width, in the middle. The others
//!   alternate: the first to the left column, the second to the right, the third left, and so
//!   on. The columns share what the block leaves, half each. The block and each column share
//!   their height by weight.

use trellis_proto::{LayoutId, Rect};

use super::master_stack::masters_left;
use crate::geometry::{Axis, share_px, span_for, split, stack_tiles, stack_within};
use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, MasterAt, Placement, Tile};

/// The `center` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Center;

/// The id of [`Center`].
pub const CENTER: LayoutId = super::id("center");

impl Layout for Center {
    fn info(&self) -> Info {
        Info::new(CENTER, "Centre: master in the middle", "|M|")
            .with_master(MasterAt::Middle)
            .with_shares(Axis::Vertical)
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let count = input.tiles.len();
        let masters = usize::from(input.params.master_count).min(count);
        let others = count.saturating_sub(masters);
        let least = input.params.option_int("min_others").unwrap_or(2).max(1);
        let enough = i64::try_from(others).is_ok_and(|others| others >= least);
        // Three columns need three pixels.
        if masters == 0 || !enough || input.area.width < 3 {
            return Ok(Placement {
                rects: masters_left(input.area, input),
                ..Placement::default()
            });
        }
        let area = input.area;
        let block_width =
            share_px(area.width, input.params.master_share).min(area.width.saturating_sub(2));
        let side = area.width.saturating_sub(block_width) / 2;
        let (left, rest) = split(area, Axis::Horizontal, side);
        let (block, right) = split(rest, Axis::Horizontal, block_width);

        let (master_tiles, other_tiles) = input.tiles.split_at(masters);
        let lefts: Vec<&Tile> = other_tiles.iter().step_by(2).collect();
        let rights: Vec<&Tile> = other_tiles.iter().skip(1).step_by(2).collect();
        let spans = [
            span_for(Axis::Horizontal, lefts.iter().copied()),
            span_for(Axis::Horizontal, master_tiles),
            span_for(Axis::Horizontal, rights.iter().copied()),
        ];
        let mut columns = [left, block, right];
        if columns
            .iter()
            .zip(spans)
            .any(|(rect, span)| span.clamp(rect.width) != rect.width)
        {
            // Only now, so that both sides are equally wide wherever they can be.
            let share = input.params.master_share;
            let weights = [(1.0 - share) / 2.0, share, (1.0 - share) / 2.0];
            let fitting = stack_within(area, Axis::Horizontal, &weights, &spans);
            for (column, fitting) in columns.iter_mut().zip(fitting) {
                *column = fitting;
            }
        }
        let [left, block, right] = columns;
        let mut rects = stack_tiles(block, Axis::Vertical, master_tiles);
        let mut left_rects = stack_tiles(left, Axis::Vertical, lefts).into_iter();
        let mut right_rects = stack_tiles(right, Axis::Vertical, rights).into_iter();
        for index in 0..others {
            let next: Option<Rect> = if index % 2 == 0 {
                left_rects.next()
            } else {
                right_rects.next()
            };
            rects.push(next.unwrap_or(area));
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
    use crate::types::{Params, Value};

    #[test]
    fn the_master_is_in_the_middle_and_the_others_alternate() -> Result<(), LayoutError> {
        let params = Params {
            master_share: 0.5,
            ..Params::default()
        };
        assert_eq!(
            place(&Center, 3, &params, None)?.rects,
            [
                rect(250, 0, 500, 600),
                rect(0, 0, 250, 600),
                rect(750, 0, 250, 600)
            ]
        );
        assert_eq!(
            place(&Center, 6, &params, None)?.rects,
            [
                rect(250, 0, 500, 600),
                rect(0, 0, 250, 200),
                rect(750, 0, 250, 300),
                rect(0, 200, 250, 200),
                rect(750, 300, 250, 300),
                rect(0, 400, 250, 200),
            ]
        );
        Ok(())
    }

    #[test]
    fn with_few_others_it_is_tile() -> Result<(), LayoutError> {
        let params = Params::default();
        assert_eq!(place(&Center, 1, &params, None)?.rects, [AREA]);
        assert_eq!(
            place(&Center, 2, &params, None)?.rects,
            [rect(0, 0, 550, 600), rect(550, 0, 450, 600)]
        );
        let mut early = Params::default();
        early.options.insert("min_others".to_owned(), Value::Int(1));
        assert_eq!(
            place(&Center, 2, &early, None)?.rects,
            [rect(225, 0, 550, 600), rect(0, 0, 225, 600)]
        );
        let none = Params {
            master_count: 0,
            ..Params::default()
        };
        assert_eq!(place(&Center, 3, &none, None)?.rects.len(), 3);
        assert_eq!(
            place(&Center, 3, &none, None)?.rects.first(),
            Some(&rect(0, 0, 1000, 200))
        );
        Ok(())
    }
}
