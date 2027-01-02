//! Changes to a set of zones, for an editor: cut one, remove one, move a border.
//!
//! Nothing here knows of windows, pixels or keys; all numbers are percent of the work area. A
//! change that makes no sense is not made and says so. What began without holes and overlaps stays
//! without them, and a set that somebody wrote by hand can be changed as well.
//!
//! # Research
//! `KWin` (`src/tiles/tile.cpp`; GPL, behaviour only): zones are cut in two halves, and one that is
//! removed gives its room to its neighbours, there half to each side. Its zones are a tree; here they
//! are plain rectangles, so that a border takes along what touches it and not its whole branch.

use super::{LEAST, MAX_ZONES, SLACK, Zone};
use crate::geometry::Axis;

/// No border can be moved so near to another one, in percent.
pub const LEAST_SIDE: f32 = 5.0;

/// How near a border has to come to one of the usual places to stay there, in percent.
const CATCH: f32 = 1.5;

/// A border of a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Border {
    /// The zone, counted from 0.
    pub zone: usize,
    /// The axis it moves along: [`Axis::Horizontal`] for the left and the right one.
    pub axis: Axis,
    /// The left or upper one of the two.
    pub near: bool,
}

/// From where to where a zone goes along `axis`.
const fn span(zone: &Zone, axis: Axis) -> (f32, f32) {
    match axis {
        Axis::Horizontal => (zone.x, zone.x + zone.w),
        Axis::Vertical => (zone.y, zone.y + zone.h),
    }
}

const fn set_span(zone: &mut Zone, axis: Axis, (from, to): (f32, f32)) {
    match axis {
        Axis::Horizontal => (zone.x, zone.w) = (from, to - from),
        Axis::Vertical => (zone.y, zone.h) = (from, to - from),
    }
}

const fn across(axis: Axis) -> Axis {
    match axis {
        Axis::Horizontal => Axis::Vertical,
        Axis::Vertical => Axis::Horizontal,
    }
}

fn same(one: f32, other: f32) -> bool {
    (one - other).abs() <= SLACK
}

/// How much two spans have in common.
fn shared(one: (f32, f32), other: (f32, f32)) -> f32 {
    one.1.min(other.1) - one.0.max(other.0)
}

/// Cuts zone `at` into two halves, next to each other along `axis`. The second one is the next in
/// the order. `false` if there are too many zones or the halves would be too small.
pub fn split(zones: &mut Vec<Zone>, at: usize, axis: Axis) -> bool {
    let full = zones.len() >= MAX_ZONES;
    let Some(zone) = zones.get_mut(at).filter(|_| !full) else {
        return false;
    };
    let (from, to) = span(zone, axis);
    if to - from < 2.0 * LEAST_SIDE {
        return false;
    }
    let middle = f32::midpoint(from, to);
    let mut second = *zone;
    set_span(zone, axis, (from, middle));
    set_span(&mut second, axis, (middle, to));
    zones.insert(at.saturating_add(1), second);
    true
}

/// Removes zone `at`. Its room goes to the neighbours on the side where the fewest fit exactly; if
/// they do on none it stays free. `false` for the last zone.
pub fn remove(zones: &mut Vec<Zone>, at: usize) -> bool {
    if zones.len() < 2 || at >= zones.len() {
        return false;
    }
    let gone = zones.remove(at);
    let sides = [Axis::Horizontal, Axis::Vertical]
        .into_iter()
        .flat_map(|axis| [(axis, true), (axis, false)]);
    let heirs = sides
        .filter_map(|(axis, before)| Some((axis, before, fitting(zones, &gone, axis, before)?)))
        .min_by_key(|(.., heirs)| heirs.len());
    if let Some((axis, before, heirs)) = heirs {
        let (from, to) = span(&gone, axis);
        for (_, zone) in zones
            .iter_mut()
            .enumerate()
            .filter(|(at, _)| heirs.contains(at))
        {
            let own = span(zone, axis);
            let wider = if before { (own.0, to) } else { (from, own.1) };
            set_span(zone, axis, wider);
        }
    }
    true
}

/// The zones at one side of `gone` if together they are just as long as it.
fn fitting(zones: &[Zone], gone: &Zone, axis: Axis, before: bool) -> Option<Vec<usize>> {
    let (from, to) = span(gone, axis);
    let side = span(gone, across(axis));
    let mut length = 0.0;
    let mut found = Vec::new();
    for (at, zone) in zones.iter().enumerate() {
        let own = span(zone, axis);
        let touches = if before {
            same(own.1, from)
        } else {
            same(own.0, to)
        };
        let along = span(zone, across(axis));
        if touches && shared(side, along) > SLACK {
            if along.0 < side.0 - SLACK || along.1 > side.1 + SLACK {
                return None;
            }
            length += along.1 - along.0;
            found.push(at);
        }
    }
    same(length, side.1 - side.0).then_some(found)
}

/// Moves a border to `to`.
///
/// Every border it touches on the same line comes along, so that no hole opens. It stays at a usual place nearby: a multiple of 5, a third, or the line of another border.
/// `None` if it is the edge of the screen, or nothing would move.
#[must_use]
pub fn move_border(zones: &[Zone], border: Border, to: f32) -> Option<Vec<Zone>> {
    let Border { zone, axis, near } = border;
    let (from, end) = span(zones.get(zone)?, axis);
    let line = if near { from } else { end };
    if !to.is_finite() || line <= SLACK || line >= 100.0 - SLACK {
        return None;
    }
    let (before, behind) = touching(zones, zone, axis, line);
    let least = before.iter().filter_map(|at| zones.get(*at));
    let low = least.map(|zone| span(zone, axis).0 + LEAST_SIDE);
    let low = low.fold(LEAST, f32::max);
    let most = behind.iter().filter_map(|at| zones.get(*at));
    let high = most.map(|zone| span(zone, axis).1 - LEAST_SIDE);
    let high = high.fold(100.0 - LEAST, f32::min);
    if low > high {
        return None;
    }
    let to = caught(zones, axis, line, to).clamp(low, high);
    if same(to, line) {
        return None;
    }
    let mut moved = zones.to_vec();
    for (at, zone) in moved.iter_mut().enumerate() {
        let own = span(zone, axis);
        if before.contains(&at) {
            set_span(zone, axis, (own.0, to));
        } else if behind.contains(&at) {
            set_span(zone, axis, (to, own.1));
        }
    }
    // Across a hole it could run into a zone it does not touch.
    (overlaps(&moved) <= overlaps(zones)).then_some(moved)
}

fn overlaps(zones: &[Zone]) -> usize {
    let pairs = zones.iter().enumerate().flat_map(|(at, one)| {
        let others = zones.iter().skip(at.saturating_add(1));
        others.filter(|other| one.overlaps(**other))
    });
    pairs.count()
}

/// The zones that end and those that begin at `line` and hang together with `zone` there.
fn touching(zones: &[Zone], zone: usize, axis: Axis, line: f32) -> (Vec<usize>, Vec<usize>) {
    let (mut before, mut behind) = (Vec::new(), Vec::new());
    let mut reach = zones.get(zone).map(|zone| span(zone, across(axis)));
    while let Some((from, to)) = reach.take() {
        for (at, zone) in zones.iter().enumerate() {
            let along = span(zone, across(axis));
            let (start, end) = span(zone, axis);
            let side = if same(end, line) {
                &mut before
            } else if same(start, line) {
                &mut behind
            } else {
                continue;
            };
            if !side.contains(&at) && shared((from, to), along) > SLACK {
                side.push(at);
                reach = Some((from.min(along.0), to.max(along.1)));
                break;
            }
        }
    }
    (before, behind)
}

/// The usual place near `to`, or `to`.
fn caught(zones: &[Zone], axis: Axis, line: f32, to: f32) -> f32 {
    let others = zones
        .iter()
        .flat_map(|zone| <[f32; 2]>::from(span(zone, axis)))
        .filter(|other| !same(*other, line));
    let usual = [(to / 5.0).round() * 5.0, 100.0 / 3.0, 200.0 / 3.0];
    others
        .chain(usual)
        .filter(|place| (place - to).abs() <= CATCH)
        .min_by(|one, other| (one - to).abs().total_cmp(&(other - to).abs()))
        .unwrap_or(to)
}

/// The border nearest to a point, no further away than `reach` (along the width and the height). The
/// edges of the screen are none.
#[must_use]
pub fn border_at(zones: &[Zone], (x, y): (f32, f32), reach: (f32, f32)) -> Option<Border> {
    let all = zones.iter().enumerate().flat_map(|(zone, area)| {
        [(Axis::Horizontal, x, y), (Axis::Vertical, y, x)]
            .into_iter()
            .flat_map(move |(axis, along, beside)| {
                let (from, to) = span(area, axis);
                let (low, high) = span(area, across(axis));
                let inside = beside >= low && beside <= high;
                [(true, from), (false, to)]
                    .into_iter()
                    .filter(move |(_, line)| inside && *line > SLACK && *line < 100.0 - SLACK)
                    .map(move |(near, line)| (Border { zone, axis, near }, (line - along).abs()))
            })
    });
    let reach = |axis| match axis {
        Axis::Horizontal => reach.0,
        Axis::Vertical => reach.1,
    };
    all.filter(|(border, away)| *away <= reach(border.axis))
        .min_by(|one, other| {
            let share =
                |(border, away): &(Border, f32)| away / reach(border.axis).max(f32::EPSILON);
            share(one).total_cmp(&share(other))
        })
        .map(|(border, _)| border)
}

/// The zone next to `from` on a side: the nearest, and of those the one beside most of it. `before`:
/// on the left or above.
#[must_use]
pub fn beside(zones: &[Zone], from: usize, axis: Axis, before: bool) -> Option<usize> {
    let own = zones.get(from)?;
    let (near, far) = span(own, axis);
    let side = span(own, across(axis));
    zones
        .iter()
        .enumerate()
        .filter_map(|(at, zone)| {
            let (start, end) = span(zone, axis);
            let away = if before { near - end } else { start - far };
            let along = shared(side, span(zone, across(axis)));
            (at != from && away >= -SLACK && along > SLACK).then_some((at, away, along))
        })
        .min_by(|one, other| one.1.total_cmp(&other.1).then(other.2.total_cmp(&one.2)))
        .map(|(at, ..)| at)
}

/// The zone at a point: the smallest, where some lie over others.
#[must_use]
pub fn zone_at(zones: &[Zone], (x, y): (f32, f32)) -> Option<usize> {
    let holds =
        |zone: &Zone| x >= zone.x && x < zone.x + zone.w && y >= zone.y && y < zone.y + zone.h;
    let all = zones.iter().enumerate().filter(|(_, zone)| holds(zone));
    all.min_by(|(_, one), (_, other)| (one.w * one.h).total_cmp(&(other.w * other.h)))
        .map(|(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn zone(x: f32, y: f32, w: f32, h: f32) -> Zone {
        Zone { x, y, w, h }
    }

    const fn border(zone: usize, axis: Axis, near: bool) -> Border {
        Border { zone, axis, near }
    }

    /// A place on the left, two below each other on the right.
    fn three() -> Vec<Zone> {
        let mut zones = vec![zone(0.0, 0.0, 100.0, 100.0)];
        assert!(split(&mut zones, 0, Axis::Horizontal));
        assert!(split(&mut zones, 1, Axis::Vertical));
        zones
    }

    /// Every spot of the screen is in one zone.
    fn is_whole(zones: &[Zone]) -> bool {
        let room: f32 = zones.iter().map(|zone| zone.w * zone.h).sum();
        overlaps(zones) == 0 && (room - 10_000.0).abs() < 1.0
    }

    #[test]
    fn a_zone_is_cut_into_two_halves_until_they_are_too_small() {
        let halves = [
            zone(0.0, 0.0, 50.0, 100.0),
            zone(50.0, 0.0, 50.0, 50.0),
            zone(50.0, 50.0, 50.0, 50.0),
        ];
        assert_eq!(three(), halves);
        let mut zones = vec![zone(0.0, 0.0, 9.0, 100.0)];
        assert!(!split(&mut zones, 0, Axis::Horizontal));
        assert!(!split(&mut zones, 1, Axis::Vertical), "there is none");
        let mut zones = vec![zone(0.0, 0.0, 100.0, 100.0)];
        let cuts = (0..200).filter(|cut| {
            let axis = if cut % 2 == 0 {
                Axis::Horizontal
            } else {
                Axis::Vertical
            };
            let at = cut % zones.len();
            split(&mut zones, at, axis)
        });
        assert_eq!(cuts.count(), MAX_ZONES - 1);
        assert!(is_whole(&zones));
    }

    #[test]
    fn what_a_removed_zone_had_goes_to_its_neighbours() {
        let mut zones = three();
        assert!(remove(&mut zones, 0), "both take their part");
        assert_eq!(
            zones,
            [zone(0.0, 0.0, 100.0, 50.0), zone(0.0, 50.0, 100.0, 50.0)]
        );
        let mut zones = three();
        assert!(remove(&mut zones, 2), "the one above it, not the long one");
        assert_eq!(
            zones,
            [zone(0.0, 0.0, 50.0, 100.0), zone(50.0, 0.0, 50.0, 100.0)]
        );
        assert!(remove(&mut zones, 1));
        assert!(!remove(&mut zones, 0), "the last one stays");
        assert_eq!(zones, [zone(0.0, 0.0, 100.0, 100.0)]);
    }

    #[test]
    fn a_border_takes_along_what_touches_it() {
        let zones = three();
        // By the upper one on the right: the lower one comes along through the left one.
        let moved = move_border(&zones, border(1, Axis::Horizontal, true), 70.2);
        let wide = [
            zone(0.0, 0.0, 70.0, 100.0),
            zone(70.0, 0.0, 30.0, 50.0),
            zone(70.0, 50.0, 30.0, 50.0),
        ];
        assert_eq!(moved.as_deref(), Some(&wide[..]));
        // The one between the two on the right leaves the left one alone.
        let moved = move_border(&zones, border(1, Axis::Vertical, false), 18.0).unwrap_or_default();
        assert_eq!(moved.first(), zones.first());
        assert!(is_whole(&moved));
        // No further than the least size, and never the edge of the screen.
        let moved = move_border(&zones, border(0, Axis::Horizontal, false), 400.0);
        assert_eq!(
            moved.unwrap_or_default().first().map(|zone| zone.w),
            Some(95.0)
        );
        for edge in [
            border(0, Axis::Horizontal, true),
            border(2, Axis::Vertical, false),
            border(9, Axis::Vertical, false),
        ] {
            assert_eq!(move_border(&zones, edge, 30.0), None);
        }
        let inner = border(0, Axis::Horizontal, false);
        assert_eq!(move_border(&zones, inner, 50.4), None, "caught where it is");
        assert_eq!(move_border(&zones, inner, f32::NAN), None);
    }

    #[test]
    fn a_border_stays_at_usual_places() {
        let zones = three();
        let inner = border(0, Axis::Horizontal, false);
        let width = |to| {
            let moved = move_border(&zones, inner, to).unwrap_or_default();
            moved.first().map_or(0.0, |zone| zone.w)
        };
        assert!((width(33.0) - 100.0 / 3.0).abs() < 0.001);
        assert!((width(36.0) - 35.0).abs() < 0.001);
        assert!(
            (width(37.5) - 37.5).abs() < 0.001,
            "between them it is free"
        );
    }

    #[test]
    fn across_a_hole_no_border_runs_into_another_zone() {
        let zones = [zone(0.0, 0.0, 20.0, 100.0), zone(50.0, 0.0, 50.0, 100.0)];
        let inner = border(0, Axis::Horizontal, false);
        assert!(move_border(&zones, inner, 50.0).is_some(), "up to it");
        assert_eq!(move_border(&zones, inner, 60.0), None);
    }

    #[test]
    fn a_point_is_at_a_border_or_in_a_zone() {
        let zones = three();
        let near = (1.0, 2.0);
        let at = border_at(&zones, (50.5, 20.0), near);
        assert!(at.is_some_and(|at| at.axis == Axis::Horizontal && at.zone < 2));
        let at = border_at(&zones, (80.0, 48.5), near);
        assert!(at.is_some_and(|at| at.axis == Axis::Vertical));
        assert_eq!(border_at(&zones, (20.0, 50.0), near), None, "none there");
        assert_eq!(border_at(&zones, (0.1, 50.0), near), None, "the screen's");
        assert_eq!(zone_at(&zones, (80.0, 80.0)), Some(2));
        assert_eq!(zone_at(&zones, (100.0, 80.0)), None);
    }
}
