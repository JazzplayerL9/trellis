//! `monocle`, also known as `max`: every window as large as the area, one seen at a time.
//!
//! The rule (`dwm`'s monocle, Awesome's `max`): every tile gets the whole area. The focused
//! tile is drawn on top; when the keyboard is on a window that is not a tile, the order stays
//! as it is.

use trellis_proto::LayoutId;

use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, Placement};

/// The `monocle` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Monocle;

impl Layout for Monocle {
    fn info(&self) -> Info {
        Info::new(LayoutId::MONOCLE, "Monocle: one window at a time", "[M]")
            .with_focus()
            .with_single()
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        Ok(Placement {
            rects: vec![input.area; input.tiles.len()],
            top: input.focused,
            memory: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::Rect;

    use super::*;
    use crate::types::{Memory, Params, Tile};

    #[test]
    fn every_window_has_the_area_and_the_focused_one_is_on_top() -> Result<(), LayoutError> {
        let area = Rect {
            x: 3,
            y: 4,
            width: 800,
            height: 601,
        };
        let tiles: Vec<Tile> = (0..4).map(Tile::new).collect();
        let (params, memory) = (Params::default(), Memory::default());
        let mut input = Input {
            area,
            output: area,
            tiles: &tiles,
            focused: Some(2),
            params: &params,
            memory: &memory,
        };
        let placed = Monocle.arrange(&input)?;
        assert_eq!(placed.rects, vec![area; 4]);
        assert_eq!(placed.top, Some(2));
        input.focused = None;
        assert_eq!(Monocle.arrange(&input)?.top, None);
        input.tiles = &[];
        assert_eq!(Monocle.arrange(&input)?.rects, []);
        let info = Monocle.info();
        assert!(info.single && info.needs_focus && info.gaps && !info.floating);
        Ok(())
    }
}
