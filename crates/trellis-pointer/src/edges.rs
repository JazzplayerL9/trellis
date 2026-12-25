//! Which edges of a window a resize moves.

use trellis_proto::Rect;

/// The edges a resize moves: none, one, or two that meet in a corner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Edges {
    /// `-1` the left edge, `1` the right one, `0` neither.
    horizontal: i8,
    /// `-1` the top edge, `1` the bottom one, `0` neither.
    vertical: i8,
}

impl Edges {
    /// The left edge.
    pub const LEFT: Self = Self::of(-1, 0);
    /// The right edge.
    pub const RIGHT: Self = Self::of(1, 0);
    /// The top edge.
    pub const TOP: Self = Self::of(0, -1);
    /// The bottom edge.
    pub const BOTTOM: Self = Self::of(0, 1);
    /// The top-left corner.
    pub const TOP_LEFT: Self = Self::of(-1, -1);
    /// The top-right corner.
    pub const TOP_RIGHT: Self = Self::of(1, -1);
    /// The bottom-left corner.
    pub const BOTTOM_LEFT: Self = Self::of(-1, 1);
    /// The bottom-right corner.
    pub const BOTTOM_RIGHT: Self = Self::of(1, 1);

    const fn of(horizontal: i8, vertical: i8) -> Self {
        Self {
            horizontal,
            vertical,
        }
    }

    /// From the value of `xdg_toplevel.resize_edge`: top 1, bottom 2, left 4, right 8, or the
    /// sum of two that meet. `None` for `none` and for values that are no edge.
    #[must_use]
    pub const fn from_xdg(value: u32) -> Option<Self> {
        Some(match value {
            1 => Self::TOP,
            2 => Self::BOTTOM,
            4 => Self::LEFT,
            5 => Self::TOP_LEFT,
            6 => Self::BOTTOM_LEFT,
            8 => Self::RIGHT,
            9 => Self::TOP_RIGHT,
            10 => Self::BOTTOM_RIGHT,
            _ => return None,
        })
    }

    /// The corner or edge of `window` nearest to the pointer: the middle third of a side is
    /// that side, everything else the corner it is closest to. In the very middle, too, it is a
    /// corner, so a resize always starts.
    #[must_use]
    pub fn nearest(window: Rect, x: f64, y: f64) -> Self {
        let share =
            |at: f64, start: i32, side: u32| (at - f64::from(start)) / f64::from(side.max(1));
        let across = share(x, window.x, window.width);
        let down = share(y, window.y, window.height);
        let third = |v: f64| i8::from(v > 2.0 / 3.0) - i8::from(v < 1.0 / 3.0);
        let half = |v: f64| if v < 0.5 { -1 } else { 1 };
        match (third(across), third(down)) {
            (0, 0) => Self::of(half(across), half(down)),
            (horizontal, vertical) => Self::of(horizontal, vertical),
        }
    }

    /// The left edge moves.
    #[must_use]
    pub const fn left(self) -> bool {
        self.horizontal < 0
    }

    /// The right edge moves.
    #[must_use]
    pub const fn right(self) -> bool {
        self.horizontal > 0
    }

    /// The top edge moves.
    #[must_use]
    pub const fn top(self) -> bool {
        self.vertical < 0
    }

    /// The bottom edge moves.
    #[must_use]
    pub const fn bottom(self) -> bool {
        self.vertical > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect {
        x: 100,
        y: 200,
        width: 300,
        height: 300,
    };

    #[test]
    fn nearest_takes_corners_sides_and_never_nothing() {
        for (x, y, want) in [
            (101.0, 201.0, Edges::TOP_LEFT),
            (250.0, 201.0, Edges::TOP),
            (399.0, 201.0, Edges::TOP_RIGHT),
            (101.0, 350.0, Edges::LEFT),
            (399.0, 350.0, Edges::RIGHT),
            (101.0, 499.0, Edges::BOTTOM_LEFT),
            (250.0, 499.0, Edges::BOTTOM),
            (399.0, 499.0, Edges::BOTTOM_RIGHT),
            // The middle ninth.
            (249.0, 349.0, Edges::TOP_LEFT),
            (251.0, 349.0, Edges::TOP_RIGHT),
            (249.0, 351.0, Edges::BOTTOM_LEFT),
            (251.0, 351.0, Edges::BOTTOM_RIGHT),
        ] {
            assert_eq!(Edges::nearest(WINDOW, x, y), want, "at {x},{y}");
        }
    }

    #[test]
    fn an_empty_window_has_a_nearest_corner_too() {
        assert_eq!(
            Edges::nearest(Rect::default(), 5.0, 5.0),
            Edges::BOTTOM_RIGHT
        );
    }

    #[test]
    fn protocol_values_are_the_edges_they_name() {
        for (value, edges) in [
            (1, Edges::TOP),
            (2, Edges::BOTTOM),
            (4, Edges::LEFT),
            (5, Edges::TOP_LEFT),
            (6, Edges::BOTTOM_LEFT),
            (8, Edges::RIGHT),
            (9, Edges::TOP_RIGHT),
            (10, Edges::BOTTOM_RIGHT),
        ] {
            assert_eq!(Edges::from_xdg(value), Some(edges));
            assert_eq!(edges.top(), value & 1 != 0);
            assert_eq!(edges.bottom(), value & 2 != 0);
            assert_eq!(edges.left(), value & 4 != 0);
            assert_eq!(edges.right(), value & 8 != 0);
        }
        for value in [0, 3, 7, 11, 12, 16, u32::MAX] {
            assert_eq!(Edges::from_xdg(value), None);
        }
    }
}
