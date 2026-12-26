//! Sticking to the edges of an area.

use trellis_proto::Rect;

use crate::len;

/// Moves `window` so that a side less than `distance` px from the same side of `area` lies on
/// it. The size never changes; `0` turns snapping off. When both sides of an axis are near,
/// the left or top one wins.
#[must_use]
pub fn snap_to_area(window: Rect, area: Rect, distance: u32) -> Rect {
    Rect {
        x: snap(window.x, window.width, area.x, area.width, distance),
        y: snap(window.y, window.height, area.y, area.height, distance),
        ..window
    }
}

fn snap(at: i32, side: u32, start: i32, room: u32, distance: u32) -> i32 {
    let last = start.saturating_add(len(room)).saturating_sub(len(side));
    if at.abs_diff(start) < distance {
        start
    } else if at.abs_diff(last) < distance {
        last
    } else {
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0,
        y: 28,
        width: 1000,
        height: 700,
    };

    fn snapped(x: i32, y: i32, distance: u32) -> (i32, i32) {
        let window = Rect {
            x,
            y,
            width: 200,
            height: 100,
        };
        let got = snap_to_area(window, AREA, distance);
        assert_eq!((got.width, got.height), (200, 100));
        (got.x, got.y)
    }

    #[test]
    fn near_sides_stick_from_both_directions() {
        assert_eq!(snapped(9, 37, 10), (0, 28));
        assert_eq!(snapped(-9, 19, 10), (0, 28));
        assert_eq!(snapped(791, 619, 10), (800, 628));
        assert_eq!(snapped(809, 637, 10), (800, 628));
    }

    #[test]
    fn others_stay_and_zero_turns_it_off() {
        assert_eq!(snapped(10, 38, 10), (10, 38));
        assert_eq!(snapped(790, 618, 10), (790, 618));
        assert_eq!(snapped(1, 29, 0), (1, 29));
    }
}
