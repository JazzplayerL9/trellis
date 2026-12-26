//! The pointer images: small bitmaps drawn by the compositor itself.
//!
//! They need no cursor theme and look the same on the GPU, in software and in captures. A
//! client may name a shape or hide the pointer. One that draws its own is not honoured yet; it gets the arrow.
//!
//! # Research
//! The names and meanings follow the CSS cursor names used by `wp_cursor_shape_v1` and the
//! freedesktop cursor naming specification. The images are our own.

use trellis_pointer::Edges;
use trellis_proto::config::RgbaColor;

use crate::headless_render::Framebuffer;

/// What the pointer looks like.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorShape {
    /// The usual arrow.
    #[default]
    Arrow,
    /// None at all.
    Hidden,
    /// Text can be selected.
    Text,
    /// Something can be clicked, such as a link.
    Hand,
    /// A point or an area can be picked.
    Crosshair,
    /// What is dragged cannot be dropped here.
    NotAllowed,
    /// The program is busy.
    Wait,
    /// Something is being moved.
    Move,
    /// A left or right edge is being moved.
    ResizeEw,
    /// A top or bottom edge is being moved.
    ResizeNs,
    /// The top-left or bottom-right corner is being moved.
    ResizeNwse,
    /// The top-right or bottom-left corner is being moved.
    ResizeNesw,
}

// '#' is the dark outline, 'W' the light fill, '.' see-through.
const ARROW: &[&str] = &[
    "#...........",
    "##..........",
    "#W#.........",
    "#WW#........",
    "#WWW#.......",
    "#WWWW#......",
    "#WWWWW#.....",
    "#WWWWWW#....",
    "#WWWWWWW#...",
    "#WWWWWWWW#..",
    "#WWWWW#####.",
    "#WW#WW#.....",
    "#W#.#WW#....",
    "##..#WW#....",
    "#....#WW#...",
    "......##....",
];
const TEXT: &[&str] = &[
    ".#######.",
    ".#WW#WW#.",
    ".###W###.",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    ".###W###.",
    ".#WW#WW#.",
    ".#######.",
];
const HAND: &[&str] = &[
    "....##.......",
    "...#WW#......",
    "...#WW#......",
    "...#WW#......",
    "...#WW###....",
    "...#WW#WW##..",
    "...#WW#WW#W#.",
    ".###WW#WW#WW#",
    "#WW#WWWWWWWW#",
    "#WWWWWWWWWWW#",
    ".#WWWWWWWWWW#",
    "..#WWWWWWWWW#",
    "..#WWWWWWWW#.",
    "...#WWWWWWW#.",
    "...#WWWWWWW#.",
    "...#########.",
];
const CROSSHAIR: &[&str] = &[
    "......###......",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "#######W#######",
    "#WWWWWW#WWWWWW#",
    "#######W#######",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "......#W#......",
    "......###......",
];
const NOT_ALLOWED: &[&str] = &[
    ".....#######.....",
    "...###WWWWW###...",
    "..##WWWWWWWWW##..",
    ".##WWWW###WWWW##.",
    ".#WWWW##.###WWW#.",
    "##WW#WW##..##WW##",
    "#WWW##WW##..#WWW#",
    "#WW####WW##.##WW#",
    "#WW#..##WW##.#WW#",
    "#WW##..##WW###WW#",
    "#WWW#...##WW#WWW#",
    "##WW##...##WWWW##",
    ".#WWW###.###WWW#.",
    ".##WWWW###WWWW##.",
    "..##WWWWWWWWW##..",
    "...###WWWWW###...",
    ".....#######.....",
];
const WAIT: &[&str] = &[
    ".###########.",
    ".#WWWWWWWWW#.",
    ".#WWWWWWWWW#.",
    ".#WWWWWWWWW#.",
    ".##WWWWWWW##.",
    "..##WWWWW##..",
    "...##WWW##...",
    "....##W##....",
    "...##WWW##...",
    "..##WWWWW##..",
    ".##WWWWWWW##.",
    ".#WWWWWWWWW#.",
    ".#WWWWWWWWW#.",
    ".#WWWWWWWWW#.",
    ".###########.",
];
const MOVE: &[&str] = &[
    ".......###.......",
    "......##W##......",
    ".....##WWW##.....",
    ".....#W#W#W#.....",
    ".....###W###.....",
    "..###..#W#..###..",
    ".##W#..#W#..#W##.",
    "##W#####W#####W##",
    "#WWWWWWWWWWWWWWW#",
    "##W#####W#####W##",
    ".##W#..#W#..#W##.",
    "..###..#W#..###..",
    ".....###W###.....",
    ".....#W#W#W#.....",
    ".....##WWW##.....",
    "......##W##......",
    ".......###.......",
];
const RESIZE_EW: &[&str] = &[
    "...###...###...",
    "..##W#...#W##..",
    ".##W##...##W##.",
    "##W#########W##",
    "#WWWWWWWWWWWWW#",
    "##W#########W##",
    ".##W##...##W##.",
    "..##W#...#W##..",
    "...###...###...",
];
const RESIZE_NS: &[&str] = &[
    "...###...",
    "..##W##..",
    ".##WWW##.",
    "##W#W#W##",
    "#W##W##W#",
    "####W####",
    "...#W#...",
    "...#W#...",
    "...#W#...",
    "####W####",
    "#W##W##W#",
    "##W#W#W##",
    ".##WWW##.",
    "..##W##..",
    "...###...",
];
const RESIZE_NWSE: &[&str] = &[
    "#######......",
    "#WWWWW#......",
    "#WW####......",
    "#W#W##.......",
    "#W##W##......",
    "#W###W##.....",
    "###.##W##.###",
    ".....##W###W#",
    "......##W##W#",
    ".......##W#W#",
    "......####WW#",
    "......#WWWWW#",
    "......#######",
];
const RESIZE_NESW: &[&str] = &[
    "......#######",
    "......#WWWWW#",
    "......####WW#",
    ".......##W#W#",
    "......##W##W#",
    ".....##W###W#",
    "###.##W##.###",
    "#W###W##.....",
    "#W##W##......",
    "#W#W##.......",
    "#WW####......",
    "#WWWWW#......",
    "#######......",
];

impl CursorShape {
    /// The shape for a resize that moves `edges`.
    #[must_use]
    pub const fn for_edges(edges: Edges) -> Self {
        let (left, right) = (edges.left(), edges.right());
        match (left || right, edges.top() || edges.bottom()) {
            (true, true) if left == edges.top() => Self::ResizeNwse,
            (true, true) => Self::ResizeNesw,
            (true, false) => Self::ResizeEw,
            _ => Self::ResizeNs,
        }
    }

    /// The image and its hotspot, the pixel that is where the pointer is.
    const fn image(self) -> (&'static [&'static str], (u32, u32)) {
        match self {
            Self::Arrow => (ARROW, (0, 0)),
            Self::Hidden => (&[], (0, 0)),
            Self::Text => (TEXT, (4, 8)),
            Self::Hand => (HAND, (4, 0)),
            Self::Crosshair => (CROSSHAIR, (7, 7)),
            Self::NotAllowed => (NOT_ALLOWED, (8, 8)),
            Self::Wait => (WAIT, (6, 7)),
            Self::Move => (MOVE, (8, 8)),
            Self::ResizeEw => (RESIZE_EW, (7, 4)),
            Self::ResizeNs => (RESIZE_NS, (4, 7)),
            Self::ResizeNwse => (RESIZE_NWSE, (6, 6)),
            Self::ResizeNesw => (RESIZE_NESW, (6, 6)),
        }
    }

    /// Width and height in image pixels.
    #[must_use]
    pub fn size(self) -> (u32, u32) {
        let rows = self.image().0;
        let side = |n: usize| u32::try_from(n).unwrap_or(0);
        (
            rows.first().map_or(0, |row| side(row.len())),
            side(rows.len()),
        )
    }

    /// The image pixel that is where the pointer is.
    #[must_use]
    pub const fn hotspot(self) -> (u32, u32) {
        self.image().1
    }

    /// Draws the image onto `fb` with its top-left corner at `(x, y)`, each image pixel `scale`
    /// px wide.
    pub fn draw(self, fb: &mut Framebuffer, x: i32, y: i32, scale: u32) {
        const OUTLINE: RgbaColor = RgbaColor {
            r: 15,
            g: 18,
            b: 22,
            a: 255,
        };
        const FILL: RgbaColor = RgbaColor {
            r: 245,
            g: 248,
            b: 252,
            a: 255,
        };
        let at = |start: i32, step: u32| u32::try_from(start.saturating_add_unsigned(step)).ok();
        let scale = scale.max(1);
        for (row, line) in (0_u32..).zip(self.image().0) {
            for (column, pixel) in (0_u32..).zip(line.bytes()) {
                let color = match pixel {
                    b'#' => OUTLINE,
                    b'W' => FILL,
                    _ => continue,
                };
                for down in 0..scale {
                    for across in 0..scale {
                        if let (Some(px), Some(py)) =
                            (at(x, column * scale + across), at(y, row * scale + down))
                        {
                            fb.set_pixel(px, py, color);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[CursorShape] = &[
        CursorShape::Arrow,
        CursorShape::Text,
        CursorShape::Hand,
        CursorShape::Crosshair,
        CursorShape::NotAllowed,
        CursorShape::Wait,
        CursorShape::Move,
        CursorShape::ResizeEw,
        CursorShape::ResizeNs,
        CursorShape::ResizeNwse,
        CursorShape::ResizeNesw,
    ];

    #[test]
    fn images_are_rectangles_with_a_drawn_hotspot() {
        for shape in ALL {
            let (rows, (x, y)) = shape.image();
            let (width, height) = shape.size();
            assert!(width > 0 && height > 0);
            for row in rows {
                assert_eq!(u32::try_from(row.len()), Ok(width), "{shape:?}");
            }
            let mut fb = Framebuffer::new(
                width,
                height,
                RgbaColor {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                },
            );
            shape.draw(&mut fb, 0, 0, 1);
            assert!(
                fb.get_pixel(x, y).is_some_and(|pixel| pixel.a == 255),
                "{shape:?}"
            );
        }
    }

    #[test]
    fn corners_and_sides_get_their_own_arrows() {
        for (edges, shape) in [
            (Edges::LEFT, CursorShape::ResizeEw),
            (Edges::RIGHT, CursorShape::ResizeEw),
            (Edges::TOP, CursorShape::ResizeNs),
            (Edges::BOTTOM, CursorShape::ResizeNs),
            (Edges::TOP_LEFT, CursorShape::ResizeNwse),
            (Edges::BOTTOM_RIGHT, CursorShape::ResizeNwse),
            (Edges::TOP_RIGHT, CursorShape::ResizeNesw),
            (Edges::BOTTOM_LEFT, CursorShape::ResizeNesw),
        ] {
            assert_eq!(CursorShape::for_edges(edges), shape, "{edges:?}");
        }
    }
}
