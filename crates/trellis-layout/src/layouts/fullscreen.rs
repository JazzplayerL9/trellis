//! `fullscreen`: every window has the whole output, bar included, without gaps.
//!
//! The rule (Awesome's `max.fullscreen`, behaviour only): every tile gets the output's
//! rectangle and the focused one is on top. The host is told that the tile on top covers the
//! output ([`Info::covers_output`]), so it can hide its bar behind it.

use trellis_proto::LayoutId;

use crate::registry::Layout;
use crate::types::{Info, Input, LayoutError, Placement};

/// The `fullscreen` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fullscreen;

/// The id of [`Fullscreen`].
pub const FULLSCREEN: LayoutId = super::id("fullscreen");

impl Layout for Fullscreen {
    fn info(&self) -> Info {
        Info::new(
            FULLSCREEN,
            "Fullscreen: one window, over the bar too",
            "[F]",
        )
        .with_focus()
        .with_single()
        .with_whole_output()
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        Ok(Placement {
            rects: vec![input.output; input.tiles.len()],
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
    fn every_window_has_the_output() -> Result<(), LayoutError> {
        let output = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let area = Rect {
            y: 28,
            height: 1052,
            ..output
        };
        let tiles = [Tile::new(1), Tile::new(2)];
        let (params, memory) = (Params::default(), Memory::default());
        let placed = Fullscreen.arrange(&Input {
            area,
            output,
            tiles: &tiles,
            focused: Some(1),
            params: &params,
            memory: &memory,
        })?;
        assert_eq!(placed.rects, [output, output]);
        assert_eq!(placed.top, Some(1));
        let info = Fullscreen.info();
        assert!(info.covers_output && info.single && info.needs_focus && !info.gaps);
        Ok(())
    }
}
