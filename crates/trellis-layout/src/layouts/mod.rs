//! The layouts that come with the crate. Each is a rule written down in its module docs, with
//! the desktop it was learned from.

use std::sync::Arc;

use trellis_proto::LayoutId;

use crate::registry::Layout;

pub mod center;
pub mod corner;
pub mod fair;
pub mod floating;
pub mod fullscreen;
pub mod lines;
pub mod magnifier;
pub mod master_stack;
pub mod monocle;
pub mod spiral;
pub mod tree;
pub mod zones;

pub use center::{CENTER, Center};
pub use corner::{CORNER_NE, CORNER_NW, CORNER_SE, CORNER_SW, Corner, CornerLayout};
pub use fair::{FAIR, FAIR_HORIZONTAL, Fair};
pub use floating::Floating;
pub use fullscreen::{FULLSCREEN, Fullscreen};
pub use lines::{COLUMNS, Lines, ROWS};
pub use magnifier::{MAGNIFIER, Magnifier};
pub use master_stack::{MasterStack, Side, TILE_BOTTOM, TILE_LEFT, TILE_TOP};
pub use monocle::Monocle;
pub use spiral::{DWINDLE, SPIRAL, Spiral};
pub use tree::{TREE, TreeLayout};
pub use zones::{MAX_ZONES, ZONES, Zone, Zones};

/// An id of this crate from its literal.
const fn id(text: &str) -> LayoutId {
    LayoutId::literal(text)
}

/// `had` with a window that is new in `ids` in the place of one that is gone, if they stand at the
/// same place and nothing else came or went: another tab of a group, or a program that a terminal
/// makes room for.
fn in_place_of_gone(had: &[u64], ids: &[u64]) -> Vec<u64> {
    if had.len() != ids.len() {
        return had.to_vec();
    }
    had.iter()
        .zip(ids)
        .map(|(old, new)| {
            if ids.contains(old) || had.contains(new) {
                *old
            } else {
                *new
            }
        })
        .collect()
}

/// Other names people know the built-in layouts by, written without separators, and the id
/// each stands for ([`crate::Registry::resolve`]).
pub(crate) const ALIASES: &[(&str, LayoutId)] = &[
    ("max", LayoutId::MONOCLE),
    ("maximized", LayoutId::MONOCLE),
    ("float", LayoutId::FLOATING),
    ("master", LayoutId::TILE),
    ("masterstack", LayoutId::TILE),
    ("tileright", LayoutId::TILE),
    ("centre", CENTER),
    ("centered", CENTER),
    ("centeredmaster", CENTER),
    ("grid", FAIR),
    ("fairv", FAIR),
    ("fairh", FAIR_HORIZONTAL),
    ("maxfullscreen", FULLSCREEN),
];

/// Every built-in layout, in the order a "next layout" key walks through them: `tile` first,
/// `floating` last.
#[must_use]
pub fn builtin() -> Vec<Arc<dyn Layout>> {
    vec![
        Arc::new(MasterStack(Side::Right)),
        Arc::new(MasterStack(Side::Left)),
        Arc::new(MasterStack(Side::Bottom)),
        Arc::new(MasterStack(Side::Top)),
        Arc::new(Center),
        Arc::new(Fair { horizontal: false }),
        Arc::new(Fair { horizontal: true }),
        Arc::new(Spiral { winding: false }),
        Arc::new(Spiral { winding: true }),
        Arc::new(TreeLayout),
        Arc::new(Zones::default()),
        Arc::new(CornerLayout(Corner::NorthWest)),
        Arc::new(CornerLayout(Corner::NorthEast)),
        Arc::new(CornerLayout(Corner::SouthWest)),
        Arc::new(CornerLayout(Corner::SouthEast)),
        Arc::new(Magnifier),
        Arc::new(Monocle),
        Arc::new(Fullscreen),
        Arc::new(Lines { rows: false }),
        Arc::new(Lines { rows: true }),
        Arc::new(Floating),
    ]
}

/// Helpers for the layouts' own tests.
#[cfg(test)]
pub(crate) mod testing {
    use trellis_proto::Rect;

    use crate::registry::Layout;
    use crate::types::{Input, LayoutError, Memory, Params, Placement, Tile};

    /// The area the tests arrange in.
    pub const AREA: Rect = rect(0, 0, 1000, 600);

    /// A rectangle.
    pub const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Arranges `count` windows of weight one in [`AREA`].
    pub fn place(
        layout: &dyn Layout,
        count: u64,
        params: &Params,
        focused: Option<usize>,
    ) -> Result<Placement, LayoutError> {
        let tiles: Vec<Tile> = (0..count).map(Tile::new).collect();
        let memory = Memory::default();
        layout.arrange(&Input {
            area: AREA,
            output: AREA,
            tiles: &tiles,
            focused,
            params,
            memory: &memory,
        })
    }
}
