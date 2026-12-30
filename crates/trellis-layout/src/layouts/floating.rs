//! `floating`: no tiling. Every window keeps the place it has; the host moves nothing.

use trellis_proto::LayoutId;

use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, Placement};

/// The `floating` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Floating;

impl Layout for Floating {
    fn info(&self) -> Info {
        Info::new(
            LayoutId::FLOATING,
            "Floating: windows stay where you put them",
            "><>",
        )
        .with_floating()
    }

    fn arrange(&self, _: &Input<'_>) -> Result<Placement, LayoutError> {
        Ok(Placement::default())
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::Rect;

    use super::*;
    use crate::types::{Memory, Params, Tile};

    #[test]
    fn it_places_nothing_and_says_so() -> Result<(), LayoutError> {
        let tiles = [Tile::new(1), Tile::new(2)];
        let (params, memory) = (Params::default(), Memory::default());
        let area = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        let placed = Floating.arrange(&Input {
            area,
            output: area,
            tiles: &tiles,
            focused: Some(0),
            params: &params,
            memory: &memory,
        })?;
        assert_eq!(placed, Placement::default());
        let info = Floating.info();
        assert!(info.floating && !info.single && !info.needs_focus);
        Ok(())
    }
}
