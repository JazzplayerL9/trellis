//! Which window, or which output, lies to the left, right, top or bottom: the geometry behind
//! the arrow keys.
//!
//! Everything here is a pure function of rectangles. It knows nothing of layouts: it is given
//! the rectangles a layout produced (with their gaps) and works for any layout, also one that
//! stacks its tiles on one place or lets them overlap.
//!
//! # The rules
//! - **From a tile** ([`tile_in_direction`]): only tiles that share part of the edge on that
//!   side count, that is, whose near edge touches the origin's edge (a layout gap apart at
//!   most) and which overlap it by more than a pixel along that edge. Among them the one used
//!   last wins. Then tiles lying on the same place (one window at a time): the next or previous
//!   one in the tiling order ([`stack_step`]). Then floating windows.
//! - **From a floating window** ([`by_angle`]): floating windows first, then tiles. Within a
//!   cone of 54 degrees around the direction the nearest middle wins; outside it the one most
//!   nearly in the direction. Nothing behind the origin is ever chosen.
//! - **Outputs** ([`output_in_direction`]): the output with the longest shared edge on that
//!   side; if none touches, the nearest one beyond that edge.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **Hyprland** 0.57 (`src/desktop/state/WindowQuery.cpp` `inDirection`,
//!   `src/helpers/math/Direction.cpp` `adjacentEdgeLength`, `src/state/MonitorQueryCore.cpp`
//!   `directionLookup`; BSD-3-Clause): the rules above for tiles, floating windows and
//!   monitors. [`adjacent_edge_length`] and its helper are a port of `adjacentEdgeLength` and
//!   `isAdjacent`; the notice is in `ATTRIBUTION.md`. Two changes: Hyprland measures boxes
//!   without gaps, Trellis is given the rectangles with their gaps and allows for one; and a
//!   window that never had the focus can be chosen here (Hyprland skips it).
//! - **Awesome** (`lib/gears/geometry.lua` `get_in_direction`; GPL, behavior only): takes the
//!   nearest corner, which often is not the window beside the focused one. Not followed.
//! - **sway** (`sway/commands/focus.c`, `sway/tree/output.c` `output_get_in_direction`; MIT):
//!   walks its container tree, which a flat list of tiles does not have; from it comes going
//!   on to the output on that side, and wrapping inside a stack of tabs.

use trellis_proto::Rect;

/// One of the four sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Toward smaller x.
    Left,
    /// Toward larger x.
    Right,
    /// Toward smaller y.
    Up,
    /// Toward larger y.
    Down,
}

impl Direction {
    /// All four, for tables and tests.
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];

    /// The side across.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Whether this goes on in a list (right, down) or back (left, up).
    #[must_use]
    pub const fn is_forward(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

/// A window as the rules see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// Its id; the origin is recognised by it.
    pub id: u64,
    /// Where it is (for a fullscreen window: the place it goes back to).
    pub rect: Rect,
    /// Whether it floats; all others are tiles.
    pub floating: bool,
    /// How recently it was used: higher is more recent, `0` is never.
    pub recency: usize,
}

/// Edges this near count as touching (Hyprland's `EDGE_STICK_THRESHOLD`).
const STICK: i64 = 2;

/// Cosine of 54 degrees (0.3 pi): the half angle of the cone in which the nearest window wins.
const CONE_COS: f64 = 0.587_785_252_292_473_1;

/// A stretch along one axis.
#[derive(Debug, Clone, Copy)]
struct Span {
    min: i64,
    max: i64,
}

impl Span {
    const fn len(self) -> i64 {
        self.max.saturating_sub(self.min)
    }

    /// The length two stretches have in common.
    fn shared(self, other: Self) -> i64 {
        self.max
            .min(other.max)
            .saturating_sub(self.min.max(other.min))
            .max(0)
    }
}

/// The horizontal and the vertical stretch of `rect`.
fn spans(rect: Rect) -> (Span, Span) {
    let (x, y) = (i64::from(rect.x), i64::from(rect.y));
    (
        Span {
            min: x,
            max: x.saturating_add(i64::from(rect.width)),
        },
        Span {
            min: y,
            max: y.saturating_add(i64::from(rect.height)),
        },
    )
}

/// Whether the low edge of `a` meets the high edge of `b`: they touch, lie at most `gap` apart,
/// or (with `allow_overlap`) overlap by no more than half of the shorter one without one
/// containing the other.
fn is_adjacent(a: Span, b: Span, gap: i64, allow_overlap: bool) -> bool {
    let apart = a.min.saturating_sub(b.max);
    if apart.abs() < STICK || (0..=gap).contains(&apart) {
        return true;
    }
    if !allow_overlap || apart >= 0 {
        return false;
    }
    if (b.min <= a.min && b.max >= a.max) || (a.min <= b.min && a.max >= b.max) {
        return false;
    }
    apart.saturating_neg().saturating_mul(2) <= a.len().min(b.len())
}

/// How much of the edge of `from` on side `dir` it shares with `to`, or `None` if `to` does not
/// lie against that edge.
///
/// `gap` is the widest space a layout leaves between two neighbours. With `allow_overlap` a
/// neighbour may also overlap `from` a little (see the module docs); outputs never do.
#[must_use]
pub fn adjacent_edge_length(
    from: Rect,
    to: Rect,
    dir: Direction,
    gap: u32,
    allow_overlap: bool,
) -> Option<u32> {
    let (from_x, from_y) = spans(from);
    let (to_x, to_y) = spans(to);
    let gap = i64::from(gap);
    let (meets, shared) = match dir {
        Direction::Left => (
            is_adjacent(from_x, to_x, gap, allow_overlap),
            from_y.shared(to_y),
        ),
        Direction::Right => (
            is_adjacent(to_x, from_x, gap, allow_overlap),
            from_y.shared(to_y),
        ),
        Direction::Up => (
            is_adjacent(from_y, to_y, gap, allow_overlap),
            from_x.shared(to_x),
        ),
        Direction::Down => (
            is_adjacent(to_y, from_y, gap, allow_overlap),
            from_x.shared(to_x),
        ),
    };
    meets.then(|| u32::try_from(shared).unwrap_or(u32::MAX))
}

/// The tile against the edge of `origin` on side `dir`.
///
/// Of those sharing more than a pixel of that edge the one used last; between equals the longer
/// shared edge, then the earlier one in `windows`. Floating windows and `origin` itself never
/// count.
#[must_use]
pub fn tile_in_direction(
    origin: &Candidate,
    windows: &[Candidate],
    dir: Direction,
    gap: u32,
) -> Option<u64> {
    let mut best: Option<(usize, u32, u64)> = None;
    for window in windows {
        if window.floating || window.id == origin.id {
            continue;
        }
        let Some(shared) = adjacent_edge_length(origin.rect, window.rect, dir, gap, true) else {
            continue;
        };
        if shared <= 1 {
            continue;
        }
        if best.is_none_or(|(recency, length, _)| (window.recency, shared) > (recency, length)) {
            best = Some((window.recency, shared, window.id));
        }
    }
    best.map(|(_, _, id)| id)
}

/// The tile after (`forward`) or before `origin` among the tiles lying exactly where it does.
///
/// They go in the order of `windows`. `None` when `origin` has that place to itself, or at the
/// end of the stack unless `wrap` is set.
#[must_use]
pub fn stack_step(
    origin: &Candidate,
    windows: &[Candidate],
    forward: bool,
    wrap: bool,
) -> Option<u64> {
    let stack: Vec<u64> = windows
        .iter()
        .filter(|w| !w.floating && w.rect == origin.rect)
        .map(|w| w.id)
        .collect();
    let at = stack.iter().position(|&id| id == origin.id)?;
    if stack.len() < 2 {
        return None;
    }
    let last = stack.len().saturating_sub(1);
    let next = match (forward, at) {
        (true, at) if at < last => at.saturating_add(1),
        (false, at) if at > 0 => at.saturating_sub(1),
        (true, _) if wrap => 0,
        (false, _) if wrap => last,
        _ => return None,
    };
    stack.get(next).copied()
}

/// The middle of `rect`.
fn middle(rect: Rect) -> (f64, f64) {
    (
        f64::from(rect.x) + f64::from(rect.width) / 2.0,
        f64::from(rect.y) + f64::from(rect.height) / 2.0,
    )
}

/// The floating window (`floating`) or the tile (not) whose middle lies in direction `dir`.
///
/// Seen from the middle of `origin`: inside the cone the nearest, else the one most nearly in
/// the direction. Between equals the one used last. A window with the same middle, or one at a
/// right angle or behind, never counts.
#[must_use]
pub fn by_angle(
    origin: &Candidate,
    windows: &[Candidate],
    dir: Direction,
    floating: bool,
) -> Option<u64> {
    let (ox, oy) = middle(origin.rect);
    // (in the cone, distance, cosine, recency, id)
    let mut best: Option<(bool, f64, f64, usize, u64)> = None;
    for window in windows {
        if window.floating != floating || window.id == origin.id {
            continue;
        }
        let (wx, wy) = middle(window.rect);
        let (dx, dy) = (wx - ox, wy - oy);
        let along = match dir {
            Direction::Left => -dx,
            Direction::Right => dx,
            Direction::Up => -dy,
            Direction::Down => dy,
        };
        let distance = dx.hypot(dy);
        if !distance.is_finite() || along <= 0.0 {
            continue;
        }
        let cosine = along / distance;
        let in_cone = cosine > CONE_COS;
        let better = best.is_none_or(|(cone, dist, cos, recency, _)| match (in_cone, cone) {
            (true, false) => true,
            (false, true) => false,
            (true, true) => distance < dist || (distance <= dist && window.recency > recency),
            (false, false) => cosine > cos || (cosine >= cos && window.recency > recency),
        });
        if better {
            best = Some((in_cone, distance, cosine, window.recency, window.id));
        }
    }
    best.map(|(_, _, _, _, id)| id)
}

/// The window to go to from `origin` in direction `dir` on one output.
///
/// The rules are in the module docs. `windows` are the windows shown there, in tiling order;
/// `origin` may be among them. `gap` is the space the layout leaves between tiles.
#[must_use]
pub fn window_in_direction(
    origin: &Candidate,
    windows: &[Candidate],
    dir: Direction,
    gap: u32,
) -> Option<u64> {
    if origin.floating {
        return by_angle(origin, windows, dir, true)
            .or_else(|| by_angle(origin, windows, dir, false));
    }
    tile_in_direction(origin, windows, dir, gap)
        .or_else(|| stack_step(origin, windows, dir.is_forward(), false))
        .or_else(|| by_angle(origin, windows, dir, true))
}

/// The index in `outputs` of the output on side `dir` of `from`.
///
/// That is the one sharing the longest stretch of that edge; if none touches it, the nearest
/// one that lies wholly beyond the edge and level with `from`. Between equals the earlier one.
#[must_use]
pub fn output_in_direction(from: Rect, outputs: &[Rect], dir: Direction) -> Option<usize> {
    let mut touching: Option<(u32, usize)> = None;
    let mut beyond: Option<(i64, usize)> = None;
    let (from_x, from_y) = spans(from);
    for (index, &output) in outputs.iter().enumerate() {
        if output == from {
            continue;
        }
        if let Some(shared) = adjacent_edge_length(from, output, dir, 0, false)
            && shared > 0
        {
            if touching.is_none_or(|(length, _)| shared > length) {
                touching = Some((shared, index));
            }
            continue;
        }
        let (to_x, to_y) = spans(output);
        let (apart, level) = match dir {
            Direction::Left => (from_x.min.saturating_sub(to_x.max), from_y.shared(to_y)),
            Direction::Right => (to_x.min.saturating_sub(from_x.max), from_y.shared(to_y)),
            Direction::Up => (from_y.min.saturating_sub(to_y.max), from_x.shared(to_x)),
            Direction::Down => (to_y.min.saturating_sub(from_y.max), from_x.shared(to_x)),
        };
        if apart >= 0 && level > 0 && beyond.is_none_or(|(nearest, _)| apart < nearest) {
            beyond = Some((apart, index));
        }
    }
    touching
        .or_else(|| beyond.map(|(_, index)| (0, index)))
        .map(|(_, index)| index)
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

    const fn tile(id: u64, rect: Rect, recency: usize) -> Candidate {
        Candidate {
            id,
            rect,
            floating: false,
            recency,
        }
    }

    const fn float(id: u64, rect: Rect, recency: usize) -> Candidate {
        Candidate {
            id,
            rect,
            floating: true,
            recency,
        }
    }

    /// A master on the left and two stacked tiles on the right, 8 px apart, 10 px from the
    /// edges of a 1280x720 output.
    fn master_and_stack() -> [Candidate; 3] {
        [
            tile(1, rect(10, 10, 689, 700), 3),
            tile(2, rect(707, 10, 563, 346), 1),
            tile(3, rect(707, 364, 563, 346), 2),
        ]
    }

    fn get(windows: &[Candidate], id: u64) -> Result<Candidate, String> {
        windows
            .iter()
            .find(|w| w.id == id)
            .copied()
            .ok_or_else(|| format!("no window {id}"))
    }

    #[test]
    fn directions_have_opposites_and_two_go_forward() {
        for dir in Direction::ALL {
            assert_ne!(dir, dir.opposite());
            assert_eq!(dir.opposite().opposite(), dir);
            assert_ne!(dir.is_forward(), dir.opposite().is_forward());
        }
        assert!(Direction::Right.is_forward() && Direction::Down.is_forward());
        assert_eq!(Direction::Left.opposite(), Direction::Right);
        assert_eq!(Direction::Up.opposite(), Direction::Down);
    }

    #[test]
    fn a_shared_edge_is_measured_on_the_side_asked_for() {
        let left = rect(0, 0, 100, 100);
        let right = rect(100, 20, 50, 200);
        assert_eq!(
            adjacent_edge_length(left, right, Direction::Right, 0, false),
            Some(80)
        );
        assert_eq!(
            adjacent_edge_length(right, left, Direction::Left, 0, false),
            Some(80)
        );
        // The wrong side, and the sides across.
        assert_eq!(
            adjacent_edge_length(left, right, Direction::Left, 0, false),
            None
        );
        assert_eq!(
            adjacent_edge_length(left, right, Direction::Up, 0, false),
            None
        );
        assert_eq!(
            adjacent_edge_length(left, right, Direction::Down, 0, false),
            None
        );
        let above = rect(30, -40, 500, 40);
        assert_eq!(
            adjacent_edge_length(left, above, Direction::Up, 0, false),
            Some(70)
        );
        assert_eq!(
            adjacent_edge_length(above, left, Direction::Down, 0, false),
            Some(70)
        );
        // Touching at a corner only: against the edge, sharing nothing.
        let corner = rect(100, 100, 10, 10);
        assert_eq!(
            adjacent_edge_length(left, corner, Direction::Right, 0, false),
            Some(0)
        );
    }

    #[test]
    fn a_gap_counts_as_touching_up_to_the_layout_gap_and_no_further() {
        let from = rect(0, 0, 100, 100);
        for (apart, gap, meets) in [
            (0, 0, true),
            (1, 0, true),
            (2, 0, false),
            (8, 8, true),
            (9, 8, false),
            (128, 128, true),
            (129, 128, false),
        ] {
            let to = rect(100 + apart, 0, 100, 100);
            assert_eq!(
                adjacent_edge_length(from, to, Direction::Right, gap, true).is_some(),
                meets,
                "{apart} px apart with a gap of {gap}"
            );
            assert_eq!(
                adjacent_edge_length(to, from, Direction::Left, gap, true).is_some(),
                meets,
                "{apart} px apart with a gap of {gap}, from the other side"
            );
        }
    }

    #[test]
    fn overlapping_neighbours_count_up_to_half_and_never_when_one_holds_the_other() {
        let from = rect(0, 0, 100, 100);
        // Overlaps the right edge by 1 px (touching), 50 px (half) and 51 px.
        for (overlap, meets) in [(1, true), (2, true), (50, true), (51, false)] {
            let to = rect(100 - overlap, 0, 100, 100);
            assert_eq!(
                adjacent_edge_length(from, to, Direction::Right, 0, true).is_some(),
                meets,
                "{overlap} px over"
            );
            // Outputs never overlap.
            assert_eq!(
                adjacent_edge_length(from, to, Direction::Right, 0, false).is_some(),
                overlap < 2,
                "{overlap} px over, no overlap allowed"
            );
        }
        // The same place, and one inside the other.
        assert_eq!(
            adjacent_edge_length(from, from, Direction::Right, 8, true),
            None
        );
        let inside = rect(40, 10, 30, 30);
        for dir in Direction::ALL {
            assert_eq!(adjacent_edge_length(from, inside, dir, 8, true), None);
            assert_eq!(adjacent_edge_length(inside, from, dir, 8, true), None);
        }
    }

    #[test]
    fn extreme_rectangles_do_not_overflow() {
        let far = rect(i32::MAX, i32::MAX, u32::MAX, u32::MAX);
        let near = rect(i32::MIN, i32::MIN, u32::MAX, u32::MAX);
        let none = rect(0, 0, 0, 0);
        for dir in Direction::ALL {
            let _ = adjacent_edge_length(far, near, dir, u32::MAX, true);
            let _ = adjacent_edge_length(near, far, dir, 0, false);
            let _ = adjacent_edge_length(none, none, dir, 0, true);
            let windows = [tile(1, far, 0), tile(2, near, 0), float(3, none, 0)];
            for origin in windows {
                let _ = window_in_direction(&origin, &windows, dir, u32::MAX);
            }
            let _ = output_in_direction(far, &[near, none, far], dir);
        }
    }

    #[test]
    fn tiles_are_found_across_the_gap_on_each_side() -> Result<(), String> {
        let windows = master_and_stack();
        let (master, top, bottom) = (get(&windows, 1)?, get(&windows, 2)?, get(&windows, 3)?);
        // From the master to the right: both stack tiles share its edge; 3 was used last.
        assert_eq!(
            tile_in_direction(&master, &windows, Direction::Right, 8),
            Some(3)
        );
        assert_eq!(
            tile_in_direction(&top, &windows, Direction::Left, 8),
            Some(1)
        );
        assert_eq!(
            tile_in_direction(&bottom, &windows, Direction::Left, 8),
            Some(1)
        );
        assert_eq!(
            tile_in_direction(&top, &windows, Direction::Down, 8),
            Some(3)
        );
        assert_eq!(
            tile_in_direction(&bottom, &windows, Direction::Up, 8),
            Some(2)
        );
        // Nothing beyond the edges of the screen.
        for (from, dir) in [
            (master, Direction::Left),
            (master, Direction::Up),
            (master, Direction::Down),
            (top, Direction::Up),
            (top, Direction::Right),
            (bottom, Direction::Down),
            (bottom, Direction::Right),
        ] {
            assert_eq!(
                tile_in_direction(&from, &windows, dir, 8),
                None,
                "{dir:?} of {}",
                from.id
            );
        }
        // Without allowing for the gap nothing is a neighbour.
        assert_eq!(
            tile_in_direction(&master, &windows, Direction::Right, 0),
            None
        );
        Ok(())
    }

    #[test]
    fn among_neighbours_the_last_used_wins_then_the_longer_edge_then_the_first() {
        let origin = tile(1, rect(0, 0, 100, 300), 9);
        let short = rect(100, 0, 100, 100);
        let long = rect(100, 100, 100, 200);
        let pick = |a: usize, b: usize| {
            let windows = [origin, tile(2, short, a), tile(3, long, b)];
            tile_in_direction(&origin, &windows, Direction::Right, 0)
        };
        assert_eq!(pick(5, 4), Some(2));
        assert_eq!(pick(4, 5), Some(3));
        // Never used, both: the longer shared edge.
        assert_eq!(pick(0, 0), Some(3));
        // Equal in all: the earlier one.
        let windows = [origin, tile(2, short, 1), tile(3, short, 1)];
        assert_eq!(
            tile_in_direction(&origin, &windows, Direction::Right, 0),
            Some(2)
        );
    }

    #[test]
    fn a_neighbour_must_share_more_than_a_pixel_of_the_edge() {
        let origin = tile(1, rect(0, 0, 100, 100), 0);
        for (shared, found) in [(0, false), (1, false), (2, true)] {
            let windows = [origin, tile(2, rect(100, 100 - shared, 100, 100), 5)];
            assert_eq!(
                tile_in_direction(&origin, &windows, Direction::Right, 0).is_some(),
                found,
                "{shared} px shared"
            );
        }
    }

    #[test]
    fn floating_windows_and_the_origin_are_no_tiles() {
        let origin = tile(1, rect(0, 0, 100, 100), 0);
        let beside = rect(100, 0, 100, 100);
        let windows = [origin, float(2, beside, 9)];
        assert_eq!(
            tile_in_direction(&origin, &windows, Direction::Right, 0),
            None
        );
        // The same id at another place is still the origin.
        let windows = [tile(1, beside, 9)];
        assert_eq!(
            tile_in_direction(&origin, &windows, Direction::Right, 0),
            None
        );
        assert_eq!(tile_in_direction(&origin, &[], Direction::Right, 0), None);
    }

    #[test]
    fn a_stack_is_walked_in_order_and_wraps_only_when_asked() -> Result<(), String> {
        let place = rect(10, 10, 1260, 700);
        let windows = [
            tile(1, place, 0),
            float(9, place, 0),
            tile(2, place, 0),
            tile(7, rect(0, 0, 5, 5), 0),
            tile(3, place, 0),
        ];
        let (first, mid, last) = (get(&windows, 1)?, get(&windows, 2)?, get(&windows, 3)?);
        assert_eq!(stack_step(&first, &windows, true, false), Some(2));
        assert_eq!(stack_step(&mid, &windows, true, false), Some(3));
        assert_eq!(stack_step(&mid, &windows, false, false), Some(1));
        assert_eq!(stack_step(&last, &windows, true, false), None);
        assert_eq!(stack_step(&first, &windows, false, false), None);
        assert_eq!(stack_step(&last, &windows, true, true), Some(1));
        assert_eq!(stack_step(&first, &windows, false, true), Some(3));
        // Alone on its place, and not in the list at all.
        let alone = get(&windows, 7)?;
        assert_eq!(stack_step(&alone, &windows, true, true), None);
        assert_eq!(stack_step(&tile(42, place, 0), &windows, true, true), None);
        // A floating window on the same place is not part of the stack.
        let floating = get(&windows, 9)?;
        assert_eq!(stack_step(&floating, &windows, true, true), None);
        Ok(())
    }

    #[test]
    fn in_the_cone_the_nearest_wins_and_outside_it_the_straightest() {
        let origin = float(1, rect(500, 500, 100, 100), 0);
        let near = float(2, rect(700, 520, 100, 100), 0);
        let far = float(3, rect(1000, 500, 100, 100), 9);
        let windows = [origin, far, near];
        assert_eq!(by_angle(&origin, &windows, Direction::Right, true), Some(2));
        // Both far off the line: the one more nearly to the right, though it is further away.
        let steep = float(4, rect(600, 100, 100, 100), 9);
        let flatter = float(5, rect(800, 0, 100, 100), 0);
        let windows = [origin, steep, flatter];
        assert_eq!(by_angle(&origin, &windows, Direction::Right, true), Some(5));
        // One in the cone beats a nearer one outside it.
        let windows = [origin, steep, far];
        assert_eq!(by_angle(&origin, &windows, Direction::Right, true), Some(3));
        let windows = [origin, far, steep];
        assert_eq!(by_angle(&origin, &windows, Direction::Right, true), Some(3));
    }

    #[test]
    fn nothing_behind_beside_or_on_the_same_middle_is_chosen() {
        let origin = float(1, rect(500, 500, 100, 100), 0);
        let above = float(2, rect(500, 100, 100, 100), 5);
        let same = float(3, rect(450, 450, 200, 200), 5);
        let windows = [origin, above, same];
        assert_eq!(by_angle(&origin, &windows, Direction::Up, true), Some(2));
        for dir in [Direction::Left, Direction::Right, Direction::Down] {
            assert_eq!(by_angle(&origin, &windows, dir, true), None, "{dir:?}");
        }
        // Tiles are asked for separately.
        assert_eq!(by_angle(&origin, &windows, Direction::Up, false), None);
        let windows = [origin, tile(4, rect(500, 100, 100, 100), 0)];
        assert_eq!(by_angle(&origin, &windows, Direction::Up, false), Some(4));
        assert_eq!(by_angle(&origin, &windows, Direction::Up, true), None);
    }

    #[test]
    fn between_equals_by_angle_the_last_used_wins() {
        let origin = float(1, rect(0, 0, 100, 100), 0);
        let place = rect(300, 0, 100, 100);
        let windows = [
            origin,
            tile(2, place, 1),
            tile(3, place, 4),
            tile(4, place, 2),
        ];
        assert_eq!(
            by_angle(&origin, &windows, Direction::Right, false),
            Some(3)
        );
        // Outside the cone too.
        let off = rect(100, 900, 100, 100);
        let windows = [origin, tile(2, off, 1), tile(3, off, 4), tile(4, off, 2)];
        assert_eq!(
            by_angle(&origin, &windows, Direction::Right, false),
            Some(3)
        );
    }

    #[test]
    fn from_a_tile_tiles_come_first_then_the_stack_then_floating_windows() -> Result<(), String> {
        let mut windows = master_and_stack().to_vec();
        // A floating window over the stack, used last of all.
        windows.push(float(4, rect(800, 200, 300, 200), 99));
        let master = get(&windows, 1)?;
        assert_eq!(
            window_in_direction(&master, &windows, Direction::Right, 8),
            Some(3)
        );
        // To the left of the master there is no tile; the floating one is not to the left.
        assert_eq!(
            window_in_direction(&master, &windows, Direction::Left, 8),
            None
        );
        // From the bottom stack tile downward: no tile; no floating window below either.
        let bottom = get(&windows, 3)?;
        assert_eq!(
            window_in_direction(&bottom, &windows, Direction::Down, 8),
            None
        );
        // A floating window alone to the right of a single tile is reached.
        let single = [
            tile(1, rect(10, 10, 600, 700), 0),
            float(2, rect(900, 300, 200, 100), 0),
        ];
        let origin = get(&single, 1)?;
        assert_eq!(
            window_in_direction(&origin, &single, Direction::Right, 8),
            Some(2)
        );
        Ok(())
    }

    #[test]
    fn one_window_at_a_time_steps_through_the_stack_before_floating_windows() -> Result<(), String>
    {
        let place = rect(10, 10, 1260, 700);
        let windows = [
            tile(1, place, 0),
            tile(2, place, 0),
            tile(3, place, 0),
            float(4, rect(900, 300, 200, 100), 0),
        ];
        let mid = get(&windows, 2)?;
        for (dir, want) in [
            (Direction::Right, 3),
            (Direction::Down, 3),
            (Direction::Left, 1),
            (Direction::Up, 1),
        ] {
            assert_eq!(
                window_in_direction(&mid, &windows, dir, 8),
                Some(want),
                "{dir:?}"
            );
        }
        // At the end of the stack the floating window to the right is next; no wrapping here.
        let last = get(&windows, 3)?;
        assert_eq!(
            window_in_direction(&last, &windows, Direction::Right, 8),
            Some(4)
        );
        assert_eq!(
            window_in_direction(&last, &windows, Direction::Down, 8),
            None
        );
        Ok(())
    }

    #[test]
    fn from_a_floating_window_floating_ones_come_first_then_tiles() -> Result<(), String> {
        let mut windows = master_and_stack().to_vec();
        windows.push(float(4, rect(300, 300, 200, 100), 0));
        windows.push(float(5, rect(900, 300, 200, 100), 0));
        let origin = get(&windows, 4)?;
        assert_eq!(
            window_in_direction(&origin, &windows, Direction::Right, 8),
            Some(5)
        );
        // No floating window to the left: the master tile, whose middle is to the left.
        assert_eq!(
            window_in_direction(&origin, &windows, Direction::Left, 8),
            Some(1)
        );
        let right = get(&windows, 5)?;
        assert_eq!(
            window_in_direction(&right, &windows, Direction::Left, 8),
            Some(4)
        );
        // Up from the right one: no floating window there, the top stack tile is.
        assert_eq!(
            window_in_direction(&right, &windows, Direction::Up, 8),
            Some(2)
        );
        Ok(())
    }

    #[test]
    fn the_output_with_the_longest_shared_edge_is_next() {
        let main = rect(0, 0, 1920, 1080);
        let right_small = rect(1920, 0, 1280, 300);
        let right_big = rect(1920, 300, 1280, 780);
        let above = rect(0, -1080, 1920, 1080);
        let outputs = [main, right_small, right_big, above];
        assert_eq!(
            output_in_direction(main, &outputs, Direction::Right),
            Some(2)
        );
        assert_eq!(output_in_direction(main, &outputs, Direction::Up), Some(3));
        assert_eq!(output_in_direction(main, &outputs, Direction::Left), None);
        assert_eq!(output_in_direction(main, &outputs, Direction::Down), None);
        assert_eq!(
            output_in_direction(right_big, &outputs, Direction::Left),
            Some(0)
        );
        assert_eq!(
            output_in_direction(right_big, &outputs, Direction::Up),
            Some(1)
        );
        assert_eq!(
            output_in_direction(above, &outputs, Direction::Down),
            Some(0)
        );
        // Equal edges: the earlier one. A mirror of the same rectangle is never next.
        let twins = [
            main,
            rect(1920, 0, 100, 1080),
            rect(1920, 0, 200, 1080),
            main,
        ];
        assert_eq!(output_in_direction(main, &twins, Direction::Right), Some(1));
        assert_eq!(
            output_in_direction(main, &[main, main], Direction::Right),
            None
        );
        assert_eq!(output_in_direction(main, &[], Direction::Right), None);
    }

    #[test]
    fn an_output_that_does_not_touch_is_found_when_it_lies_level_beyond_the_edge() {
        let main = rect(0, 0, 1920, 1080);
        let far = rect(4000, 500, 1280, 720);
        let nearer = rect(2000, 1000, 1280, 720);
        let diagonal = rect(2000, 1080, 1280, 720);
        let outputs = [main, far, nearer, diagonal];
        assert_eq!(
            output_in_direction(main, &outputs, Direction::Right),
            Some(2)
        );
        assert_eq!(
            output_in_direction(main, &[main, far], Direction::Right),
            Some(1)
        );
        // Not level with it (shares no height), overlapping it, or on the other side.
        assert_eq!(
            output_in_direction(main, &[diagonal], Direction::Right),
            None
        );
        assert_eq!(
            output_in_direction(main, &[rect(1000, 0, 1920, 1080)], Direction::Right),
            None
        );
        assert_eq!(output_in_direction(main, &[far], Direction::Left), None);
        // One that touches wins over a nearer-looking one that does not.
        let touching = rect(1920, 1000, 800, 600);
        assert_eq!(
            output_in_direction(main, &[nearer, touching], Direction::Right),
            Some(1)
        );
    }
}
