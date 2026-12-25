//! The rectangle of a window while the pointer moves or resizes it.
//!
//! Everything is computed from the values at the start, never from the last step, so rounding
//! and limits cannot add up: back at the starting point the window is as it was.

use trellis_proto::Rect;

use crate::{Edges, len, to_px};

/// A pointer position, in the coordinates of the windows.
pub type At = (f64, f64);

/// The least and greatest size a window may be given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeLimits {
    min: (u32, u32),
    max: (u32, u32),
}

impl Default for SizeLimits {
    /// At least one pixel, and no greatest size.
    fn default() -> Self {
        Self::new((1, 1), (0, 0))
    }
}

impl SizeLimits {
    /// Limits as clients declare them: `0` is no limit in that direction. A greatest size below
    /// the least one is raised to it.
    #[must_use]
    pub fn new(min: (u32, u32), max: (u32, u32)) -> Self {
        let min = (min.0.max(1), min.1.max(1));
        let upper = |max: u32, min: u32| if max == 0 { u32::MAX } else { max.max(min) };
        Self {
            min,
            max: (upper(max.0, min.0), upper(max.1, min.1)),
        }
    }

    /// The same limits for a frame `border` px wider on every side.
    #[must_use]
    pub const fn with_border(self, border: u32) -> Self {
        let both = border.saturating_mul(2);
        Self {
            min: (
                self.min.0.saturating_add(both),
                self.min.1.saturating_add(both),
            ),
            max: (
                self.max.0.saturating_add(both),
                self.max.1.saturating_add(both),
            ),
        }
    }

    /// The nearest size within the limits.
    #[must_use]
    pub fn clamp(self, width: u32, height: u32) -> (u32, u32) {
        (
            width.clamp(self.min.0, self.max.0),
            height.clamp(self.min.1, self.max.1),
        )
    }
}

/// A window being moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Move {
    window: Rect,
    from: At,
}

impl Move {
    /// Starts moving `window` with the pointer at `from`.
    #[must_use]
    pub const fn new(window: Rect, from: At) -> Self {
        Self { window, from }
    }

    /// Where the window is with the pointer at `to`.
    #[must_use]
    pub fn at(&self, to: At) -> Rect {
        Rect {
            x: self.window.x.saturating_add(to_px(to.0 - self.from.0)),
            y: self.window.y.saturating_add(to_px(to.1 - self.from.1)),
            ..self.window
        }
    }
}

/// A window being resized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resize {
    window: Rect,
    edges: Edges,
    from: At,
    limits: SizeLimits,
}

impl Resize {
    /// Starts moving `edges` of `window` with the pointer at `from`.
    #[must_use]
    pub const fn new(window: Rect, edges: Edges, from: At, limits: SizeLimits) -> Self {
        Self {
            window,
            edges,
            from,
            limits,
        }
    }

    /// The edges being moved.
    #[must_use]
    pub const fn edges(&self) -> Edges {
        self.edges
    }

    /// The rectangle the user asks for with the pointer at `to`. A side that is not being moved
    /// keeps its length, even outside the limits.
    #[must_use]
    pub fn at(&self, to: At) -> Rect {
        let (dx, dy) = (to_px(to.0 - self.from.0), to_px(to.1 - self.from.1));
        let grown = |side: u32, by: i32, less: bool, more: bool| {
            let by = match (less, more) {
                (true, _) => by.saturating_neg(),
                (_, true) => by,
                _ => 0,
            };
            side.saturating_add_signed(by)
        };
        let edges = self.edges;
        let width = grown(self.window.width, dx, edges.left(), edges.right());
        let height = grown(self.window.height, dy, edges.top(), edges.bottom());
        let (width_ok, height_ok) = self.limits.clamp(width, height);
        self.sized(
            if edges.left() || edges.right() {
                width_ok
            } else {
                width
            },
            if edges.top() || edges.bottom() {
                height_ok
            } else {
                height
            },
        )
    }

    /// The rectangle with a size the client chose itself, such as whole text cells: the edges
    /// that are not being moved stay where they are.
    #[must_use]
    pub fn sized(&self, width: u32, height: u32) -> Rect {
        let start = |at: i32, old: u32, new: u32, moves: bool| {
            if moves {
                at.saturating_add(len(old)).saturating_sub(len(new))
            } else {
                at
            }
        };
        let old = self.window;
        Rect {
            x: start(old.x, old.width, width, self.edges.left()),
            y: start(old.y, old.height, height, self.edges.top()),
            width,
            height,
        }
    }
}

/// The share of the first part of a split while its divider is dragged.
///
/// It was `ratio` with the pointer at `from`, and the pointer is now at `to`, along `length` px.
/// The result may lie outside `0..=1`; what is sensible is up to the layout. Without a length it
/// stays `ratio`.
#[must_use]
pub fn split_ratio(ratio: f32, from: f64, to: f64, length: u32) -> f32 {
    if length == 0 {
        return ratio;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a ratio needs no more than f32"
    )]
    let change = ((to - from) / f64::from(length)) as f32;
    if change.is_finite() {
        ratio + change
    } else {
        ratio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect {
        x: 100,
        y: 200,
        width: 400,
        height: 300,
    };
    const FROM: At = (110.0, 210.0);

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn resized(edges: Edges, by: (f64, f64), limits: SizeLimits) -> Rect {
        Resize::new(WINDOW, edges, FROM, limits).at((FROM.0 + by.0, FROM.1 + by.1))
    }

    #[test]
    fn a_move_follows_the_pointer_and_comes_back() {
        let drag = Move::new(WINDOW, FROM);
        assert_eq!(drag.at((60.4, 250.6)), rect(50, 241, 400, 300));
        assert_eq!(drag.at(FROM), WINDOW);
        assert_eq!(drag.at((f64::NAN, 210.0)), WINDOW);
    }

    #[test]
    fn every_edge_moves_only_itself() {
        let any = SizeLimits::default();
        for (edges, want) in [
            (Edges::LEFT, rect(130, 200, 370, 300)),
            (Edges::RIGHT, rect(100, 200, 430, 300)),
            (Edges::TOP, rect(100, 220, 400, 280)),
            (Edges::BOTTOM, rect(100, 200, 400, 320)),
            (Edges::TOP_LEFT, rect(130, 220, 370, 280)),
            (Edges::TOP_RIGHT, rect(100, 220, 430, 280)),
            (Edges::BOTTOM_LEFT, rect(130, 200, 370, 320)),
            (Edges::BOTTOM_RIGHT, rect(100, 200, 430, 320)),
        ] {
            assert_eq!(resized(edges, (30.0, 20.0), any), want, "{edges:?}");
        }
    }

    #[test]
    fn at_a_limit_the_opposite_edge_stays() {
        let limits = SizeLimits::new((200, 150), (500, 350));
        assert_eq!(
            resized(Edges::TOP_LEFT, (390.0, 290.0), limits),
            rect(300, 350, 200, 150)
        );
        assert_eq!(
            resized(Edges::TOP_LEFT, (-900.0, -900.0), limits),
            rect(0, 150, 500, 350)
        );
        assert_eq!(
            resized(Edges::BOTTOM_RIGHT, (-9999.0, -9999.0), limits),
            rect(100, 200, 200, 150)
        );
    }

    #[test]
    fn a_side_that_is_not_moved_ignores_the_limits() {
        let limits = SizeLimits::new((500, 500), (0, 0));
        assert_eq!(
            resized(Edges::RIGHT, (200.0, 0.0), limits),
            rect(100, 200, 600, 300)
        );
        assert_eq!(
            resized(Edges::BOTTOM, (0.0, 300.0), limits),
            rect(100, 200, 400, 600)
        );
    }

    #[test]
    fn limits_read_zero_as_none_and_never_contradict() {
        let none = SizeLimits::new((0, 0), (0, 0));
        assert_eq!(none.clamp(0, 0), (1, 1));
        assert_eq!(none.clamp(9999, 9999), (9999, 9999));
        let odd = SizeLimits::new((300, 0), (200, 80));
        assert_eq!(odd.clamp(250, 100), (300, 80));
        let framed = SizeLimits::new((10, 20), (30, 0)).with_border(2);
        assert_eq!(framed.clamp(0, 0), (14, 24));
        assert_eq!(framed.clamp(99, 99), (34, 99));
    }

    #[test]
    fn a_size_of_the_clients_own_is_anchored_too() {
        let resize = Resize::new(WINDOW, Edges::TOP_LEFT, FROM, SizeLimits::default());
        assert_eq!(resize.sized(390, 285), rect(110, 215, 390, 285));
        assert_eq!(resize.edges(), Edges::TOP_LEFT);
        let resize = Resize::new(WINDOW, Edges::RIGHT, FROM, SizeLimits::default());
        assert_eq!(resize.sized(390, 285), rect(100, 200, 390, 285));
    }

    #[test]
    fn a_split_follows_the_pointer() {
        assert!((split_ratio(0.5, 100.0, 200.0, 1000) - 0.6).abs() < 1e-6);
        assert!((split_ratio(0.5, 200.0, 100.0, 1000) - 0.4).abs() < 1e-6);
        assert!((split_ratio(0.5, 0.0, 100.0, 0) - 0.5).abs() < f32::EPSILON);
        assert!((split_ratio(0.5, f64::NAN, 100.0, 10) - 0.5).abs() < f32::EPSILON);
    }
}
