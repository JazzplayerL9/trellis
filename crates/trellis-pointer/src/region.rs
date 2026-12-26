//! Keeping a pointer inside a region.
//!
//! For `zwp_confined_pointer_v1` and anything like it: a game or drawing program names a region,
//! and the pointer slides along its border instead of leaving it.

use trellis_proto::Rect;

use crate::drag::At;

/// The longest way followed in one step; a mouse never moves further at once.
const MOST_STEPS: u32 = 16_384;

/// An area made of rectangles that are added and taken away in order, as in `wl_region`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Region {
    parts: Vec<(bool, Rect)>,
}

impl From<Rect> for Region {
    fn from(rect: Rect) -> Self {
        let mut region = Self::default();
        region.add(rect);
        region
    }
}

impl Region {
    /// Adds `rect`.
    pub fn add(&mut self, rect: Rect) {
        self.parts.push((true, rect));
    }

    /// Takes `rect` away from what was added before it.
    pub fn subtract(&mut self, rect: Rect) {
        self.parts.push((false, rect));
    }

    /// Whether the point is in the region. The right and bottom borders are not.
    #[must_use]
    pub fn contains(&self, (x, y): At) -> bool {
        let inside = |rect: Rect| {
            let (left, top) = (f64::from(rect.x), f64::from(rect.y));
            x >= left
                && y >= top
                && x < left + f64::from(rect.width)
                && y < top + f64::from(rect.height)
        };
        self.parts
            .iter()
            .rfind(|(_, rect)| inside(*rect))
            .is_some_and(|(added, _)| *added)
    }
}

/// Where a pointer at `from` gets on its way to `to` without leaving any of `regions`.
///
/// It slides along a border it cannot cross, and does not jump over gaps. On the way it comes
/// as far as the last pixel before the border. A pointer that is outside to begin with goes
/// where it wants: whether to hold it at all is the caller's decision.
#[must_use]
pub fn confine(from: At, to: At, regions: &[Region]) -> At {
    let inside = |at: At| regions.iter().all(|region| region.contains(at));
    if !inside(from) || !to.0.is_finite() || !to.1.is_finite() {
        return to;
    }
    let way = (to.0 - from.0, to.1 - from.1);
    let steps = way.0.abs().max(way.1.abs()).ceil().max(1.0);
    let steps = steps.min(f64::from(MOST_STEPS));
    let step = (way.0 / steps, way.1 / steps);
    let mut at = from;
    let mut slid = false;
    for done in 0..MOST_STEPS {
        if f64::from(done) >= steps {
            break;
        }
        let across = (at.0 + step.0, at.1);
        let down = (at.0, at.1 + step.1);
        let both = (across.0, down.1);
        let next = [both, across, down].into_iter().find(|&next| inside(next));
        match next {
            Some(next) => {
                slid |= next != both;
                at = next;
            }
            None => return at,
        }
    }
    // Without rounding errors from the steps if nothing was in the way.
    if slid || !inside(to) { at } else { to }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn near(got: At, want: At) {
        assert!(
            (got.0 - want.0).abs() < 1.0 && (got.1 - want.1).abs() < 1.0,
            "{got:?}, not {want:?}"
        );
    }

    #[test]
    fn later_parts_decide() {
        let mut region = Region::from(rect(0, 0, 100, 100));
        region.subtract(rect(20, 20, 20, 20));
        region.add(rect(30, 30, 5, 5));
        for (at, want) in [
            ((0.0, 0.0), true),
            ((99.9, 99.9), true),
            ((100.0, 50.0), false),
            ((50.0, 100.0), false),
            ((-0.1, 50.0), false),
            ((25.0, 25.0), false),
            ((32.0, 32.0), true),
        ] {
            assert_eq!(region.contains(at), want, "{at:?}");
        }
        assert!(!Region::default().contains((0.0, 0.0)));
    }

    #[test]
    fn a_free_way_is_followed_exactly() {
        let area = [Region::from(rect(0, 0, 100, 100))];
        let to = (33.37, 71.91);
        assert_eq!(confine((10.1, 10.2), to, &area), to);
        assert_eq!(confine((10.1, 10.2), (10.1, 10.2), &area), (10.1, 10.2));
        // Not a pointer this region holds.
        assert_eq!(confine((200.0, 5.0), (300.0, 5.0), &area), (300.0, 5.0));
        assert_eq!(confine((1.0, 5.0), (300.0, 5.0), &[]), (300.0, 5.0));
    }

    #[test]
    fn it_slides_along_the_border_to_the_last_pixel() {
        let area = [Region::from(rect(0, 0, 100, 100))];
        let got = confine((50.0, 50.0), (500.0, 80.0), &area);
        assert!(got.0 >= 99.0 && got.0 < 100.0, "{got:?}");
        near(got, (99.5, 80.0));
        let got = confine((50.0, 50.0), (-900.0, -900.0), &area);
        assert!(
            (0.0..1.0).contains(&got.0) && (0.0..1.0).contains(&got.1),
            "{got:?}"
        );
    }

    #[test]
    fn it_goes_round_a_corner_but_not_over_a_gap() {
        let mut two = Region::from(rect(0, 0, 100, 100));
        two.add(rect(150, 0, 100, 100));
        near(confine((50.0, 50.0), (200.0, 50.0), &[two]), (99.5, 50.0));
        // An L: right along the floor of the upright, then on.
        let mut bent = Region::from(rect(0, 0, 50, 100));
        bent.add(rect(0, 50, 200, 50));
        near(confine((49.0, 20.0), (120.0, 90.0), &[bent]), (89.0, 90.0));
    }

    #[test]
    fn every_region_counts() {
        let both = [
            Region::from(rect(0, 0, 100, 100)),
            Region::from(rect(50, 0, 100, 100)),
        ];
        near(confine((60.0, 10.0), (0.0, 10.0), &both), (50.5, 10.0));
        near(confine((60.0, 10.0), (140.0, 10.0), &both), (99.5, 10.0));
    }
}
