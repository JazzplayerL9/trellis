//! `magnifier`: the focused window large in the middle, the others behind it.
//!
//! The rule (Awesome's `magnifier`, behaviour only):
//! - One window has the whole area.
//! - Else the focused tile (the first one while the keyboard is not on a tile) lies in the
//!   middle, `sqrt(master_share)` of the width and of the height, so it covers `master_share`
//!   of the area, and is drawn on top.
//! - The others lie behind it as strips of the whole width, one above the other with equal
//!   height, in tiling order starting after the focused one and wrapping round.
//!
//! The host arranges again when the focus changes.

use trellis_proto::LayoutId;

use crate::geometry::{Axis, centered, share_px, stack_fitting};
use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, MasterAt, Placement};

/// The `magnifier` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Magnifier;

/// The id of [`Magnifier`].
pub const MAGNIFIER: LayoutId = super::id("magnifier");

impl Layout for Magnifier {
    fn info(&self) -> Info {
        Info::new(MAGNIFIER, "Magnifier: the focused window in front", "[+]")
            .with_master(MasterAt::Middle)
            .with_focus()
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let area = input.area;
        let count = input.tiles.len();
        if count <= 1 {
            return Ok(Placement {
                rects: vec![area; count],
                ..Placement::default()
            });
        }
        let front = input.focused.filter(|at| *at < count).unwrap_or(0);
        let side = input.params.master_share.max(0.0).sqrt();
        let front_least = input.tiles.get(front).map_or((0, 0), |tile| tile.min);
        let middle = centered(
            area,
            share_px(area.width, side).max(front_least.0),
            share_px(area.height, side).max(front_least.1),
        );
        let strips = stack_fitting(
            area,
            Axis::Vertical,
            input
                .tiles
                .iter()
                .cycle()
                .skip(front.saturating_add(1))
                .take(count.saturating_sub(1)),
        );
        let mut rects = vec![area; count];
        for (offset, strip) in (1..count).zip(strips) {
            let index = front.saturating_add(offset) % count;
            if let Some(slot) = rects.get_mut(index) {
                *slot = strip;
            }
        }
        if let Some(slot) = rects.get_mut(front) {
            *slot = middle;
        }
        Ok(Placement {
            rects,
            top: Some(front),
            memory: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::testing::{AREA, place, rect};
    use crate::types::Params;

    #[test]
    fn the_focused_window_is_in_front_and_the_rest_are_strips() -> Result<(), LayoutError> {
        let params = Params {
            master_share: 0.64,
            ..Params::default()
        };
        assert_eq!(place(&Magnifier, 1, &params, Some(0))?.rects, [AREA]);
        assert_eq!(place(&Magnifier, 1, &params, Some(0))?.top, None);

        let placed = place(&Magnifier, 4, &params, Some(1))?;
        assert_eq!(placed.top, Some(1));
        assert_eq!(
            placed.rects,
            [
                rect(0, 400, 1000, 200), // wraps round: the last strip
                rect(100, 60, 800, 480), // 0.8 of each side
                rect(0, 0, 1000, 200),   // the one after the focused comes first
                rect(0, 200, 1000, 200),
            ]
        );
        // No tile has the keyboard: the first is in front.
        let unfocused = place(&Magnifier, 3, &params, None)?;
        assert_eq!(unfocused.top, Some(0));
        assert_eq!(unfocused.rects.first(), Some(&rect(100, 60, 800, 480)));
        assert!(Magnifier.info().needs_focus);
        Ok(())
    }
}
