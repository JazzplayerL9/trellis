//! Where widgets go: finding room for a new one, and keeping every one on the screen.
//!
//! All sizes are logical pixels. The area is the output without the bar, which is also what a
//! layer surface's margins are measured from.

use trellis_proto::Rect;
use trellis_rhai_host::widgets::Place;

/// Space kept free at the edges when the desktop chooses the place.
const EDGE: i32 = 24;

/// Space between two widgets it places.
const GAP: i32 = 16;

/// A size in logical pixels.
pub type Size = (u32, u32);

fn signed(size: Size) -> (i32, i32) {
    let int = |v: u32| i32::try_from(v).unwrap_or(i32::MAX / 4).min(i32::MAX / 4);
    (int(size.0), int(size.1))
}

/// `place`, moved as little as needed for `size` to lie inside `area`. Something larger than
/// the area shows its top-left corner.
#[must_use]
pub fn keep_inside(place: Place, size: Size, area: Size) -> Place {
    let ((w, h), (aw, ah)) = (signed(size), signed(area));
    Place {
        x: place.x.min(aw.saturating_sub(w)).max(0),
        y: place.y.min(ah.saturating_sub(h)).max(0),
    }
}

/// How much of something windows hide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Covered {
    /// All of it can be seen.
    Not,
    /// Some of it can be seen.
    Partly,
    /// Nothing of it can be seen, though it may take several windows to hide it.
    Fully,
}

/// How much of `what` the `windows` above it hide together.
#[must_use]
pub fn covered(what: Rect, windows: impl IntoIterator<Item = Rect>) -> Covered {
    let whole = Edges::of(what);
    let mut seen = vec![whole];
    for window in windows {
        let window = Edges::of(window);
        seen = seen.iter().flat_map(|part| part.without(window)).collect();
    }
    match seen.as_slice() {
        [] => Covered::Fully,
        [part] if *part == whole => Covered::Not,
        _ => Covered::Partly,
    }
}

/// A rectangle by its edges; the right and bottom ones lie just outside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Edges {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

impl Edges {
    fn of(rect: Rect) -> Self {
        let (left, top) = (i64::from(rect.x), i64::from(rect.y));
        Self {
            left,
            top,
            right: left + i64::from(rect.width),
            bottom: top + i64::from(rect.height),
        }
    }

    const fn is_empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    /// What `other` leaves of it: the strips above, below, left and right of `other`.
    fn without(self, other: Self) -> Vec<Self> {
        let hidden = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if hidden.is_empty() {
            return vec![self];
        }
        let beside = Self {
            top: hidden.top,
            bottom: hidden.bottom,
            ..self
        };
        [
            Self {
                bottom: hidden.top,
                ..self
            },
            Self {
                top: hidden.bottom,
                ..self
            },
            Self {
                right: hidden.left,
                ..beside
            },
            Self {
                left: hidden.right,
                ..beside
            },
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect()
    }
}

/// A free place for a widget of `size`: down the right edge, then further columns to the left.
/// With no room anywhere it goes to the top right, over the others.
#[must_use]
pub fn find_room(size: Size, taken: &[(Place, Size)], area: Size) -> Place {
    let ((w, h), (aw, ah)) = (signed(size), signed(area));
    let first = Place {
        x: aw.saturating_sub(w).saturating_sub(EDGE),
        y: EDGE,
    };
    let blocker = |at: Place| {
        taken.iter().find(|(place, size)| {
            let (tw, th) = signed(*size);
            at.x < place.x.saturating_add(tw).saturating_add(GAP)
                && place.x < at.x.saturating_add(w).saturating_add(GAP)
                && at.y < place.y.saturating_add(th).saturating_add(GAP)
                && place.y < at.y.saturating_add(h).saturating_add(GAP)
        })
    };
    let mut at = first;
    // Each step passes a widget or starts a column, so this ends long before the bound.
    for _ in 0..1000 {
        if at.y > EDGE && at.y.saturating_add(h) > ah.saturating_sub(EDGE) {
            at = Place {
                x: at.x.saturating_sub(w).saturating_sub(GAP),
                y: EDGE,
            };
        }
        if at.x < 0 {
            break;
        }
        match blocker(at) {
            Some((place, size)) => {
                at.y = place.y.saturating_add(signed(*size).1).saturating_add(GAP);
            }
            None => return keep_inside(at, size, area),
        }
    }
    keep_inside(first, size, area)
}

/// A place named by the AI: a corner, an edge's middle or `center`.
#[must_use]
pub fn named(name: &str, size: Size, area: Size) -> Option<Place> {
    let ((w, h), (aw, ah)) = (signed(size), signed(area));
    let (left, center, right) = (EDGE, (aw - w) / 2, aw - w - EDGE);
    let (top, middle, bottom) = (EDGE, (ah - h) / 2, ah - h - EDGE);
    let (x, y) = match name {
        "top-left" => (left, top),
        "top" => (center, top),
        "top-right" => (right, top),
        "left" => (left, middle),
        "center" => (center, middle),
        "right" => (right, middle),
        "bottom-left" => (left, bottom),
        "bottom" => (center, bottom),
        "bottom-right" => (right, bottom),
        _ => return None,
    };
    Some(keep_inside(Place { x, y }, size, area))
}

/// The names [`named`] knows.
pub const PLACE_NAMES: [&str; 9] = [
    "top-left",
    "top",
    "top-right",
    "left",
    "center",
    "right",
    "bottom-left",
    "bottom",
    "bottom-right",
];

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Size = (1000, 700);

    #[test]
    fn new_widgets_fill_columns_from_the_right_without_overlap() {
        let mut taken: Vec<(Place, Size)> = Vec::new();
        for n in 0..9 {
            let size = (200, 150 + (n % 3) * 40);
            let at = find_room(size, &taken, AREA);
            for (place, other) in &taken {
                let apart = |a: i32, aw: u32, b: i32, bw: u32| {
                    a + signed((aw, 0)).0 <= b || b + signed((bw, 0)).0 <= a
                };
                assert!(
                    apart(at.x, size.0, place.x, other.0) || apart(at.y, size.1, place.y, other.1),
                    "widget {n}"
                );
            }
            assert_eq!(keep_inside(at, size, AREA), at);
            taken.push((at, size));
        }
        assert_eq!(taken.first().map(|t| t.0), Some(Place { x: 776, y: 24 }));
        assert_eq!(taken.get(1).map(|t| t.0), Some(Place { x: 776, y: 190 }));
        // When it is full they still land on the screen.
        for _ in 0..50 {
            taken.push((find_room((200, 150), &taken, AREA), (200, 150)));
        }
        assert!(taken.iter().all(|(p, s)| keep_inside(*p, *s, AREA) == *p));
    }

    #[test]
    fn places_stay_on_the_screen() {
        let at = |x, y| keep_inside(Place { x, y }, (200, 100), AREA);
        assert_eq!(at(-5, -5), Place { x: 0, y: 0 });
        assert_eq!(at(801, 601), Place { x: 800, y: 600 });
        assert_eq!(at(800, 600), Place { x: 800, y: 600 });
        assert_eq!(at(i32::MAX, i32::MIN), Place { x: 800, y: 0 });
        assert_eq!(
            keep_inside(Place { x: 9, y: 9 }, (u32::MAX, u32::MAX), AREA),
            Place { x: 0, y: 0 }
        );
        assert_eq!(find_room((5000, 5000), &[], (0, 0)), Place { x: 0, y: 0 });
    }

    #[test]
    fn every_name_is_a_place() {
        for name in PLACE_NAMES {
            assert!(named(name, (200, 100), AREA).is_some(), "{name}");
        }
        assert_eq!(
            named("bottom-right", (200, 100), AREA),
            Some(Place { x: 776, y: 576 })
        );
        assert_eq!(named("nowhere", (1, 1), AREA), None);
    }

    #[test]
    fn windows_hide_what_they_lie_on_together() {
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let widget = rect(100, 50, 200, 100);
        for (windows, expected) in [
            (vec![], Covered::Not),
            // Edge to edge on all four sides, and empty windows.
            (
                vec![
                    rect(0, 50, 100, 100),
                    rect(300, 50, 50, 100),
                    rect(100, 0, 200, 50),
                    rect(100, 150, 200, 9),
                    rect(150, 60, 0, 50),
                ],
                Covered::Not,
            ),
            (vec![widget], Covered::Fully),
            (vec![rect(-10, -10, 1000, 1000)], Covered::Fully),
            // One pixel in, one pixel short.
            (vec![rect(0, 0, 101, 51)], Covered::Partly),
            (vec![rect(299, 149, 90, 90)], Covered::Partly),
            (vec![rect(101, 50, 199, 100)], Covered::Partly),
            (vec![rect(100, 50, 200, 99)], Covered::Partly),
            // A hole in the middle, then filled.
            (vec![rect(150, 80, 20, 20)], Covered::Partly),
            (
                vec![rect(0, 0, 200, 300), rect(200, 0, 200, 300)],
                Covered::Fully,
            ),
            (
                vec![rect(0, 0, 200, 300), rect(201, 0, 200, 300)],
                Covered::Partly,
            ),
            (vec![rect(i32::MAX, 0, u32::MAX, u32::MAX)], Covered::Not),
        ] {
            assert_eq!(covered(widget, windows.clone()), expected, "{windows:?}");
        }
    }
}
