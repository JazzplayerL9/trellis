//! Where widgets go: finding room for a new one, and keeping every one on the screen.
//!
//! All sizes are logical pixels. The area is the output without the bar, which is also what a
//! layer surface's margins are measured from.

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
}
