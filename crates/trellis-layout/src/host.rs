//! What the window manager does around a layout: the gaps, and never trusting the answer.
//!
//! # The gap rule
//! A layout tiles its area without gaps. The host shrinks the work area by `outer - inner / 2`
//! on each side first and every rectangle by `inner / 2` on each side afterwards. The result is
//! `outer` pixels between a window and the edge of the work area and `inner` pixels between two
//! windows, and no layout has to know about gaps. An odd `inner` is split with the smaller half
//! on the left and on top. (Where `outer` is less than half of `inner` the area grows instead,
//! so the numbers still come out.) This is how Awesome does it; see the crate docs.
//!
//! # Who makes room for a large window
//! A window that needs more than its part takes it from the others ([`Tile::min`]). A layout only
//! knows how small those can be at worst, and a terminal can be tiny: the one next to the large
//! window would be left a strip while others still have plenty. So the host first asks for a
//! comfortable size (`COMFORTABLE`) for each, or what it would have without the large window if that is less
//! (many windows, or a border the user moved), then for half of it, and only then for the least.
//! niri shares again within one column, and in Awesome the windows after the large one get what is
//! left (behaviour only); this goes across the whole screen, for every layout alike.
//!
//! # A window that cannot fill its place
//! A window may have a greatest size ([`Tile::max`]). It stays tiled, and the others get what it
//! cannot use, as in niri. What nobody can use stays free around it, and it stands in the middle,
//! as in sway. (Hyprland makes such a window float, which takes it out of the order.)
//!
//! # Gaps give way
//! If a window gets less than its least size, the gaps are halved, and then left out, if that is
//! not enough for it. The same if one would be smaller than `SMALLEST`. sway does this with the
//! second rule alone (`sway/tree/arrange.c`; behaviour only). Where the windows do not fit even
//! then, the gaps stay out: they must not come back as more windows are opened.
//!
//! # The answer is checked
//! A wrong number of rectangles, an empty one or one that is nowhere on the output: the answer
//! is thrown away, the built-in tile layout arranges instead, and [`Arranged::problem`] says why
//! so that the host can tell the user once. Rectangles that stick out are cut to the output. No
//! window is ever left without a place or with an empty one.

use trellis_proto::{LayoutId, Rect};

use crate::geometry::{centered, clipped, union};
use crate::layouts::MasterStack;
use crate::registry::{Layout, Registry};
use crate::types::{Change, Edges, Info, Input, LayoutError, Memory, Params, Placement, Tile};

/// The room left free around tiled windows, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Gaps {
    /// Between two windows.
    pub inner: u16,
    /// Between a window and the edge of the work area.
    pub outer: u16,
}

impl Gaps {
    /// The part of `inner` on the left and top side of a window, and the part on the right and
    /// bottom side.
    fn halves(self) -> (i64, i64) {
        let low = self.inner / 2;
        (i64::from(low), i64::from(self.inner.saturating_sub(low)))
    }

    /// The area a layout tiles so that [`Self::around`] leaves `outer` at the edges of
    /// `work_area`. Never empty.
    #[must_use]
    pub fn area(self, work_area: Rect) -> Rect {
        let (low, high) = self.halves();
        let outer = i64::from(self.outer);
        let (near, far) = (outer.saturating_sub(low), outer.saturating_sub(high));
        let width = i64::from(work_area.width)
            .saturating_sub(near)
            .saturating_sub(far);
        let height = i64::from(work_area.height)
            .saturating_sub(near)
            .saturating_sub(far);
        Rect {
            x: shifted(work_area.x, near),
            y: shifted(work_area.y, near),
            width: u32::try_from(width.max(1)).unwrap_or(1),
            height: u32::try_from(height.max(1)).unwrap_or(1),
        }
    }

    /// A rectangle of the layout with its half of the inner gap taken off every side. Never
    /// empty: a rectangle too small for the gap keeps one pixel.
    #[must_use]
    pub fn around(self, rect: Rect) -> Rect {
        let (low, _) = self.halves();
        let inner = u32::from(self.inner);
        let side = |length: u32| -> (i64, u32) {
            if length > inner {
                (low, length.saturating_sub(inner))
            } else {
                (low.min(i64::from(length.saturating_sub(1))), 1)
            }
        };
        let (dx, width) = side(rect.width);
        let (dy, height) = side(rect.height);
        Rect {
            x: shifted(rect.x, dx),
            y: shifted(rect.y, dy),
            width,
            height,
        }
    }
}

fn shifted(start: i32, by: i64) -> i32 {
    let moved = i64::from(start).saturating_add(by);
    i32::try_from(moved).unwrap_or(if moved < 0 { i32::MIN } else { i32::MAX })
}

/// What a window keeps when another one needs room, if there is enough: a few lines of text.
const COMFORTABLE: (u32, u32) = (300, 160);

/// A window smaller than this is of no use. As in sway.
const SMALLEST: (u32, u32) = (100, 60);

/// [`Layout::arrange`], with the room for large windows taken from those who have it; see the
/// [module docs](self).
fn arrange_fairly(layout: &dyn Layout, input: &Input<'_>) -> Result<Placement, LayoutError> {
    let fits = |placement: &Placement| {
        placement
            .rects
            .iter()
            .zip(input.tiles)
            .all(|(rect, tile)| rect.width >= tile.min.0 && rect.height >= tile.min.1)
    };
    let asking = |min_of: &dyn Fn(usize, &Tile) -> (u32, u32)| {
        let tiles: Vec<Tile> = input
            .tiles
            .iter()
            .enumerate()
            .map(|(index, tile)| Tile {
                min: min_of(index, tile),
                ..*tile
            })
            .collect();
        layout.arrange(&Input {
            tiles: &tiles,
            ..*input
        })
    };
    let free = asking(&|_, _| (0, 0))?;
    if fits(&free) {
        return Ok(free);
    }
    for part in [1, 2] {
        let placement = asking(&|index, tile| {
            let own = free.rects.get(index).copied().unwrap_or_default();
            let kept = |own: u32, comfortable: u32, (min, max): (u32, u32)| {
                let most = if max == 0 { u32::MAX } else { max };
                own.min(comfortable / part).min(most).max(min)
            };
            (
                kept(own.width, COMFORTABLE.0, (tile.min.0, tile.max.0)),
                kept(own.height, COMFORTABLE.1, (tile.min.1, tile.max.1)),
            )
        })?;
        if fits(&placement) {
            return Ok(placement);
        }
    }
    layout.arrange(input)
}

/// `rect` no larger than `within` and moved the shortest way so that it lies inside.
fn moved_inside(rect: Rect, within: Rect) -> Rect {
    let fit = |start: i32, length: u32, low: i32, room: u32| -> (i32, u32) {
        let length = length.min(room);
        let highest = i64::from(low) + i64::from(room) - i64::from(length);
        let start = i64::from(start).clamp(i64::from(low), highest.max(i64::from(low)));
        (i32::try_from(start).unwrap_or(low), length)
    };
    let (x, width) = fit(rect.x, rect.width, within.x, within.width);
    let (y, height) = fit(rect.y, rect.height, within.y, within.height);
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A rectangle that has at least one pixel.
fn never_empty(rect: Rect) -> Rect {
    Rect {
        width: rect.width.max(1),
        height: rect.height.max(1),
        ..rect
    }
}

/// What the host knows when it asks for an arrangement.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// The output without bars and docks.
    pub work_area: Rect,
    /// The whole output.
    pub output: Rect,
    /// The tiled windows on screen, in tiling order.
    pub tiles: &'a [Tile],
    /// Index into `tiles` of the window with the keyboard, if it is one of them.
    pub focused: Option<usize>,
    /// The parameters of the workspace; brought inside their limits before the layout sees them.
    pub params: &'a Params,
    /// What the layout remembered for this workspace.
    pub memory: &'a Memory,
    /// The gaps to leave.
    pub gaps: Gaps,
}

/// A checked arrangement: what the host can apply as it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Arranged {
    /// The layout that made [`Self::rects`]: the one asked for, or `tile` after a problem.
    pub layout: LayoutId,
    /// One rectangle per tile, gaps taken off, none empty. Empty if there are no tiles or the
    /// layout places nothing ([`Info::floating`]).
    pub rects: Vec<Rect>,
    /// The place of each tile: its rectangle, or more where the window cannot fill it.
    pub places: Vec<Rect>,
    /// Index of the tile to draw above the others.
    pub top: Option<usize>,
    /// New memory of the layout, if it changed and fits [`Memory::MAX_BYTES`].
    pub memory: Option<Memory>,
    /// Why the layout that was asked for was not used.
    pub problem: Option<LayoutError>,
}

impl Arranged {
    const fn nothing(layout: LayoutId) -> Self {
        Self {
            layout,
            rects: Vec::new(),
            places: Vec::new(),
            top: None,
            memory: None,
            problem: None,
        }
    }
}

/// `rect`, or as much of its middle as a window with the greatest size `max` can fill.
fn filled(rect: Rect, max: (u32, u32)) -> Rect {
    let side = |own: u32, max: u32| if max == 0 { own } else { max };
    centered(rect, side(rect.width, max.0), side(rect.height, max.1))
}

/// Checks a layout's answer against `input` and cuts it to `limit`.
fn checked(
    answer: Result<Placement, LayoutError>,
    input: &Input<'_>,
    limit: Rect,
) -> Result<Placement, LayoutError> {
    let mut placement = answer?;
    let expected = input.tiles.len();
    if placement.rects.len() != expected {
        return Err(LayoutError::WrongCount {
            expected,
            got: placement.rects.len(),
        });
    }
    for (index, rect) in placement.rects.iter_mut().enumerate() {
        if rect.width == 0 || rect.height == 0 {
            return Err(LayoutError::EmptyRect { index });
        }
        *rect = clipped(*rect, limit).ok_or(LayoutError::OffScreen { index })?;
    }
    placement.top = placement.top.filter(|top| *top < expected);
    placement.memory = placement.memory.filter(Memory::fits);
    Ok(placement)
}

/// Whether the order in `change`, if it has one, has each of `tiles` once.
fn complete(change: &Change, tiles: &[Tile]) -> bool {
    let sorted = |mut ids: Vec<u64>| {
        ids.sort_unstable();
        ids
    };
    change.order.as_ref().is_none_or(|order| {
        sorted(order.clone()) == sorted(tiles.iter().map(|tile| tile.id).collect())
    })
}

/// Whether a host may keep what the change remembers.
fn usable(change: &Change) -> bool {
    change.memory.as_ref().is_none_or(Memory::fits)
}

/// A request as a layout may see it: parameters inside their limits, sizes with the gaps.
struct Prepared {
    params: Params,
    output: Rect,
    /// The tiles as they are, for a layout without gaps.
    bare: Vec<Tile>,
    /// The tiles with the gap around each.
    wider: Vec<Tile>,
}

impl Prepared {
    fn new(request: &Request<'_>) -> Self {
        let inner = u32::from(request.gaps.inner);
        let with_gap = |side: u32| {
            if side == 0 {
                0
            } else {
                side.saturating_add(inner)
            }
        };
        // A client may say that its greatest size is below its least; the least counts.
        let most = |max: u32, min: u32| if max == 0 { 0 } else { max.max(min) };
        let bare: Vec<Tile> = request
            .tiles
            .iter()
            .map(|tile| Tile {
                max: (most(tile.max.0, tile.min.0), most(tile.max.1, tile.min.1)),
                ..*tile
            })
            .collect();
        let wider = bare
            .iter()
            .map(|tile| Tile {
                min: (with_gap(tile.min.0), with_gap(tile.min.1)),
                max: (with_gap(tile.max.0), with_gap(tile.max.1)),
                ..*tile
            })
            .collect();
        Self {
            params: request.params.sanitized(),
            output: never_empty(request.output),
            bare,
            wider,
        }
    }

    fn input<'a>(&'a self, info: &Info, request: &Request<'a>) -> Input<'a> {
        Input {
            area: if info.gaps {
                request.gaps.area(request.work_area)
            } else {
                never_empty(request.work_area)
            },
            output: self.output,
            tiles: if info.gaps { &self.wider } else { &self.bare },
            focused: request.focused.filter(|at| *at < request.tiles.len()),
            params: &self.params,
            memory: request.memory,
        }
    }
}

impl Registry {
    /// What layout `id` would change if an edge of tile `at` were dragged by `by` pixels
    /// ([`Layout::resize`]), starting from the memory in `request`. `None` if it leaves that to
    /// the host or nothing would move.
    #[must_use]
    pub fn resize(
        &self,
        id: LayoutId,
        request: &Request<'_>,
        at: usize,
        edges: Edges,
        by: (i32, i32),
    ) -> Option<Change> {
        let (layout, info) = self.get(id).zip(self.info(id))?;
        let prepared = Prepared::new(request);
        let change = layout.resize(&prepared.input(info, request), at, edges, by);
        change.filter(usable)
    }

    /// What layout `id` would change if tile `at` were let go of at the point `to`
    /// ([`Layout::drop_at`]). `None` if it leaves that to the host, or gives an order that does
    /// not have every tile once.
    #[must_use]
    pub fn drop_at(
        &self,
        id: LayoutId,
        request: &Request<'_>,
        at: usize,
        to: (i32, i32),
    ) -> Option<Change> {
        let (layout, info) = self.get(id).zip(self.info(id))?;
        let prepared = Prepared::new(request);
        let change = layout.drop_at(&prepared.input(info, request), at, to)?;
        (complete(&change, request.tiles) && usable(&change)).then_some(change)
    }

    /// Whether the next window opens before or behind the focused tile in the tiling order, if
    /// the user has chosen that in layout `id` ([`Layout::next_before`]).
    #[must_use]
    pub fn next_before(&self, id: LayoutId, memory: &Memory) -> Option<bool> {
        self.get(id)?.next_before(memory)
    }

    /// What layout `id` would change on the command `text` ([`Layout::message`]).
    ///
    /// # Errors
    /// [`LayoutError::Unknown`] without such a layout, or what the layout itself says.
    pub fn message(
        &self,
        id: LayoutId,
        request: &Request<'_>,
        text: &str,
    ) -> Result<Option<Change>, LayoutError> {
        let (layout, info) = self
            .get(id)
            .zip(self.info(id))
            .ok_or(LayoutError::Unknown(id))?;
        let prepared = Prepared::new(request);
        let change = layout.message(&prepared.input(info, request), text)?;
        Ok(change.filter(|change| complete(change, request.tiles) && usable(change)))
    }

    /// Arranges the tiles of `request` with layout `id`, by the rules in the
    /// [module docs](crate::host): gaps added, the answer checked, `tile` instead of an answer
    /// that cannot be used. Always gives every tile a rectangle that is not empty, unless the
    /// layout is a floating one.
    #[must_use]
    pub fn arrange(&self, id: LayoutId, request: &Request<'_>) -> Arranged {
        let first = self.arrange_once(id, request);
        let gaps = request.gaps;
        let has_gaps = self.info(first.layout).is_some_and(|info| info.gaps);
        if first.problem.is_some() || !has_gaps || gaps == Gaps::default() {
            return first;
        }
        // Every window its least size counts more than none too small to use.
        let good = |arranged: &Arranged| {
            let all = |least: &dyn Fn(&Tile) -> (u32, u32)| {
                let mut pairs = arranged.rects.iter().zip(request.tiles);
                pairs.all(|(rect, tile)| {
                    let least = least(tile);
                    rect.width >= least.0 && rect.height >= least.1
                })
            };
            let usable = |most: u32, smallest: u32| match most {
                0 => smallest,
                most => smallest.min(most),
            };
            (
                all(&|tile| tile.min),
                all(&|tile| {
                    (
                        usable(tile.max.0, SMALLEST.0),
                        usable(tile.max.1, SMALLEST.1),
                    )
                }),
            )
        };
        let (mut best, mut how_good) = {
            let how_good = good(&first);
            (first, how_good)
        };
        for part in [2, 0] {
            if how_good == (true, true) {
                break;
            }
            let less = |gap: u16| gap.checked_div(part).unwrap_or(0);
            let gaps = Gaps {
                inner: less(gaps.inner),
                outer: less(gaps.outer),
            };
            let next = self.arrange_once(id, &Request { gaps, ..*request });
            if next.problem.is_none() && good(&next) >= how_good {
                how_good = good(&next);
                best = next;
            }
        }
        best
    }

    /// [`Self::arrange`] with just these gaps.
    fn arrange_once(&self, id: LayoutId, request: &Request<'_>) -> Arranged {
        let fallback = MasterStack::default();
        let fallback_info = fallback.info();
        let found = self.get(id).map(|layout| &**layout).zip(self.info(id));
        let unknown = found.is_none().then_some(LayoutError::Unknown(id));
        let (layout, info): (&dyn Layout, &Info) = found.unwrap_or((&fallback, &fallback_info));
        if info.floating || request.tiles.is_empty() {
            return Arranged {
                problem: unknown,
                ..Arranged::nothing(info.id)
            };
        }

        let prepared = Prepared::new(request);
        let input_for = |info: &Info| prepared.input(info, request);
        let bare = &prepared.bare;
        let output = prepared.output;
        let finish = |info: &Info, placement: Placement, problem: Option<LayoutError>| {
            let places: Vec<Rect> = placement
                .rects
                .into_iter()
                .map(|rect| {
                    if info.gaps {
                        // Where the outer gap is smaller than half the inner one the area
                        // reaches past the work area; a tile too small for its gap must not
                        // stay out there, off the screen.
                        moved_inside(
                            request.gaps.around(rect),
                            union(never_empty(request.work_area), output),
                        )
                    } else {
                        rect
                    }
                })
                .collect();
            Arranged {
                layout: info.id,
                rects: places
                    .iter()
                    .zip(bare)
                    .map(|(place, tile)| filled(*place, tile.max))
                    .collect(),
                places,
                top: placement.top,
                memory: placement.memory,
                problem,
            }
        };

        let input = input_for(info);
        let limit = union(input.area, output);
        match checked(arrange_fairly(layout, &input), &input, limit) {
            Ok(placement) => finish(info, placement, unknown),
            Err(problem) => {
                let input = input_for(&fallback_info);
                let limit = union(input.area, output);
                let placement = checked(arrange_fairly(&fallback, &input), &input, limit)
                    .unwrap_or_else(
                        // Cannot happen: the tile layout is tested for every input. Still, no
                        // window is left without a place.
                        |_| Placement {
                            rects: vec![input.area; input.tiles.len()],
                            top: input.focused,
                            memory: None,
                        },
                    );
                finish(&fallback_info, placement, unknown.or(Some(problem)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use trellis_proto::layout_id::LayoutIdError;

    use super::*;

    const WORK: Rect = Rect {
        x: 0,
        y: 28,
        width: 1920,
        height: 1052,
    };
    const OUTPUT: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    fn tiles(count: u64) -> Vec<Tile> {
        (1..=count).map(Tile::new).collect()
    }

    fn request<'a>(
        tiles: &'a [Tile],
        params: &'a Params,
        memory: &'a Memory,
        gaps: Gaps,
    ) -> Request<'a> {
        Request {
            work_area: WORK,
            output: OUTPUT,
            tiles,
            focused: None,
            params,
            memory,
            gaps,
        }
    }

    /// A layout that answers whatever the test tells it to.
    struct Fixed(&'static str, Result<Placement, LayoutError>);

    impl Layout for Fixed {
        fn info(&self) -> Info {
            Info::new(
                LayoutId::parse(self.0).unwrap_or_default(),
                "A test layout",
                "?",
            )
        }

        fn arrange(&self, _: &Input<'_>) -> Result<Placement, LayoutError> {
            self.1.clone()
        }
    }

    fn registry_with(layout: Fixed) -> Result<(Registry, LayoutId), LayoutError> {
        let mut registry = Registry::builtin();
        let id = layout.info().id;
        registry.register(Arc::new(layout))?;
        Ok((registry, id))
    }

    #[test]
    fn a_window_gets_its_least_size_where_there_is_room() -> Result<(), LayoutIdError> {
        let (params, memory) = (Params::default(), Memory::default());
        let gaps = Gaps {
            inner: 8,
            outer: 10,
        };
        let registry = Registry::builtin();
        let mut tested = 0;
        for id in [
            "tile",
            "tile_left",
            "tile_bottom",
            "tile_top",
            "center",
            "columns",
            "rows",
            "fair",
            "fair_horizontal",
            "dwindle",
            "spiral",
            "tree",
            "corner_nw",
            "corner_se",
            "magnifier",
        ] {
            for count in 2..=5_u64 {
                for big in 0..count {
                    let mut tiles = tiles(count);
                    for tile in &mut tiles {
                        tile.min = (75, 50);
                    }
                    let index = usize::try_from(big).unwrap_or_default();
                    if let Some(tile) = tiles.get_mut(index) {
                        tile.min = (1000, 600);
                    }
                    let request = request(&tiles, &params, &memory, gaps);
                    let arranged = registry.arrange(LayoutId::parse(id)?, &request);
                    let got = arranged.rects.get(index).copied().unwrap_or_default();
                    assert!(
                        got.width >= 1000 && got.height >= 600,
                        "{id}, {big} of {count}: {got:?}"
                    );
                    let area =
                        |rect: &Rect| (u64::from(rect.width) + 8) * (u64::from(rect.height) + 8);
                    tested += 1;
                    if id == "magnifier" {
                        // Its windows overlap.
                        continue;
                    }
                    let all = gaps.area(WORK);
                    assert_eq!(
                        arranged.rects.iter().map(area).sum::<u64>(),
                        u64::from(all.width) * u64::from(all.height),
                        "{id}, {big} of {count}: holes or overlaps"
                    );
                }
            }
        }
        assert_eq!(tested, 15 * 14);
        Ok(())
    }

    const ALL: [&str; 17] = [
        "tile",
        "tile_left",
        "tile_bottom",
        "tile_top",
        "center",
        "columns",
        "rows",
        "fair",
        "fair_horizontal",
        "dwindle",
        "spiral",
        "tree",
        "corner_nw",
        "corner_se",
        "magnifier",
        "monocle",
        "fullscreen",
    ];

    #[test]
    fn a_window_is_never_larger_than_it_can_be_and_stands_in_its_place() -> Result<(), LayoutIdError>
    {
        let (params, memory) = (Params::default(), Memory::default());
        let gaps = Gaps {
            inner: 8,
            outer: 10,
        };
        let registry = Registry::builtin();
        for id in ALL {
            for count in 1..=5_u64 {
                for small in 0..usize::try_from(count).unwrap_or_default() {
                    let mut tiles = tiles(count);
                    if let Some(tile) = tiles.get_mut(small) {
                        // Below the least, which then counts.
                        (tile.min, tile.max) = ((320, 50), (300, 200));
                    }
                    let asked = request(&tiles, &params, &memory, gaps);
                    let arranged = registry.arrange(LayoutId::parse(id)?, &asked);
                    assert_eq!(arranged.problem, None);
                    let label = format!("{id}, {small} of {count}: {:?}", arranged.rects);
                    let got = arranged.rects.get(small).copied().unwrap_or_default();
                    assert!(got.width == 320 && got.height == 200, "{label}");
                    for (index, one) in arranged.rects.iter().enumerate() {
                        assert_eq!(clipped(*one, OUTPUT), Some(*one), "{label}");
                        for other in arranged.rects.iter().skip(index + 1) {
                            let apart = clipped(*one, *other).is_none();
                            let layered = ["magnifier", "monocle", "fullscreen"].contains(&id);
                            assert!(apart || layered, "{label}");
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn others_get_what_a_window_cannot_use() -> Result<(), LayoutIdError> {
        let (params, memory) = (Params::default(), Memory::default());
        let registry = Registry::builtin();
        let rects = |id: &str, small: usize, count: u64| -> Result<Vec<Rect>, LayoutIdError> {
            let mut tiles = tiles(count);
            if let Some(tile) = tiles.get_mut(small) {
                tile.max = (400, 300);
            }
            let asked = request(&tiles, &params, &memory, Gaps::default());
            Ok(registry.arrange(LayoutId::parse(id)?, &asked).rects)
        };
        let size = |rect: Option<&Rect>| rect.map(|rect| (rect.width, rect.height));
        for id in [
            "tile",
            "tile_left",
            "columns",
            "fair",
            "dwindle",
            "corner_nw",
        ] {
            for small in [0, 1] {
                let two = rects(id, small, 2)?;
                assert_eq!(size(two.get(small)), Some((400, 300)), "{id}");
                assert_eq!(size(two.get(1 - small)), Some((1520, 1052)), "{id}");
            }
        }
        // In a column the others of the column get the height, and it stays in the middle of its
        // place, since the column is wider for them.
        let four = rects("tile", 2, 4)?;
        assert_eq!(
            size(four.get(1)),
            Some((four.get(1).map_or(0, |r| r.width), 376))
        );
        assert_eq!(four.get(1).map(|r| r.height), four.get(3).map(|r| r.height));
        let middle = |r: Option<&Rect>| r.map(|r| r.x + i32::try_from(r.width / 2).unwrap_or(0));
        assert_eq!(middle(four.get(1)), middle(four.get(2)));
        Ok(())
    }

    #[test]
    fn gaps_give_way_as_far_as_the_windows_need() {
        let (params, memory) = (Params::default(), Memory::default());
        let gaps = Gaps {
            inner: 40,
            outer: 40,
        };
        let left_edge = |least: u32| {
            let mut tiles = tiles(2);
            for tile in &mut tiles {
                tile.min = (least, 50);
            }
            let asked = request(&tiles, &params, &memory, gaps);
            let arranged = Registry::builtin().arrange(LayoutId::TILE, &asked);
            arranged.rects.first().map(|rect| rect.x)
        };
        assert_eq!(left_edge(900), Some(40), "2 x 900 + 3 x 40 is all there is");
        assert_eq!(left_edge(910), Some(20));
        assert_eq!(left_edge(960), Some(0));
        assert_eq!(left_edge(961), Some(0), "too large even without gaps");
    }

    #[test]
    fn gaps_never_come_back_as_windows_are_opened() -> Result<(), LayoutIdError> {
        let (params, memory) = (Params::default(), Memory::default());
        let gaps = Gaps {
            inner: 40,
            outer: 40,
        };
        for id in ["tile", "columns", "rows"] {
            let mut last = 40;
            for count in 1..=60 {
                let tiles = tiles(count);
                let asked = request(&tiles, &params, &memory, gaps);
                let arranged = Registry::builtin().arrange(LayoutId::parse(id)?, &asked);
                let edge = arranged.rects.iter().map(|rect| rect.x).min();
                let edge = edge.unwrap_or_default() - WORK.x;
                assert!(edge <= last, "{id}: {edge} after {last} with {count}");
                last = edge;
            }
            assert_eq!(last, 0, "{id}");
        }
        Ok(())
    }

    #[test]
    fn gaps_give_way_before_windows_get_too_small_to_use() {
        let (params, memory) = (Params::default(), Memory::default());
        let gaps = Gaps {
            inner: 40,
            outer: 10,
        };
        let least_height = |count: u64| {
            let tiles = tiles(count);
            let asked = request(&tiles, &params, &memory, gaps);
            let arranged = Registry::builtin().arrange(LayoutId::TILE, &asked);
            arranged.rects.iter().map(|rect| rect.height).min()
        };
        assert!(least_height(11).is_some_and(|height| height >= 60));
        assert!(least_height(16).is_some_and(|height| height >= 60));
    }

    #[test]
    fn a_large_window_leaves_no_strip_where_others_have_room() -> Result<(), LayoutIdError> {
        let (params, memory) = (Params::default(), Memory::default());
        let registry = Registry::builtin();
        let mut tiles = tiles(4);
        for (index, tile) in tiles.iter_mut().enumerate() {
            tile.min = if index == 2 { (750, 453) } else { (75, 50) };
        }
        for id in ["dwindle", "spiral", "tile", "columns", "fair"] {
            let request = Request {
                work_area: Rect {
                    width: 1500,
                    height: 972,
                    ..WORK
                },
                output: Rect {
                    width: 1500,
                    height: 1000,
                    ..OUTPUT
                },
                ..request(&tiles, &params, &memory, Gaps::default())
            };
            let rects = registry.arrange(LayoutId::parse(id)?, &request).rects;
            assert_eq!(rects.len(), 4);
            for (rect, tile) in rects.iter().zip(&tiles) {
                assert!(rect.width >= tile.min.0 && rect.height >= tile.min.1);
                assert!(rect.width >= 200 && rect.height >= 150, "{id}: {rects:?}");
            }
        }
        // What the user made small stays small: only the large window is given room.
        let narrow = Params {
            master_share: 0.1,
            ..params
        };
        if let Some(tile) = tiles.get_mut(2) {
            tile.min = (75, 600);
        }
        let request = request(&tiles, &narrow, &memory, Gaps::default());
        let rects = registry.arrange(LayoutId::TILE, &request).rects;
        assert_eq!(rects.first().map(|rect| rect.width), Some(192));
        assert!(rects.get(2).is_some_and(|rect| rect.height >= 600));
        Ok(())
    }

    #[test]
    fn outer_is_left_at_the_edges_and_inner_between_windows() -> Result<(), String> {
        for (inner, outer) in [
            (8_u16, 10_u16),
            (9, 10),
            (10, 0),
            (0, 0),
            (0, 7),
            (7, 3),
            (1, 1),
        ] {
            let gaps = Gaps { inner, outer };
            let (params, memory, windows) = (Params::default(), Memory::default(), tiles(3));
            let got = Registry::builtin()
                .arrange(LayoutId::TILE, &request(&windows, &params, &memory, gaps));
            assert_eq!(got.problem, None);
            let [master, upper, lower] = <[Rect; 3]>::try_from(got.rects)
                .map_err(|rects| format!("three rectangles, got {rects:?}"))?;
            let (inner, outer) = (i32::from(inner), i32::from(outer));
            let right = |r: Rect| r.x + i32::try_from(r.width).unwrap_or(0);
            let bottom = |r: Rect| r.y + i32::try_from(r.height).unwrap_or(0);
            let label = format!("inner {inner}, outer {outer}");
            // The edges of the work area.
            assert_eq!(master.x, WORK.x + outer, "{label}: left");
            assert_eq!(master.y, WORK.y + outer, "{label}: top");
            assert_eq!(bottom(master), 1080 - outer, "{label}: bottom");
            assert_eq!(right(upper), 1920 - outer, "{label}: right");
            assert_eq!(upper.y, WORK.y + outer, "{label}: top of the stack");
            assert_eq!(bottom(lower), 1080 - outer, "{label}: bottom of the stack");
            // Between windows.
            assert_eq!(upper.x - right(master), inner, "{label}: beside");
            assert_eq!(lower.y - bottom(upper), inner, "{label}: below");
            assert_eq!(lower.x, upper.x, "{label}");
        }
        Ok(())
    }

    #[test]
    fn gaps_larger_than_the_screen_leave_every_window_a_pixel() {
        let gaps = Gaps {
            inner: 100,
            outer: 100,
        };
        let tiny = Rect {
            x: 0,
            y: 0,
            width: 5,
            height: 5,
        };
        let (params, memory, windows) = (Params::default(), Memory::default(), tiles(4));
        for work_area in [tiny, Rect::default()] {
            let got = Registry::builtin().arrange(
                LayoutId::TILE,
                &Request {
                    work_area,
                    output: work_area,
                    ..request(&windows, &params, &memory, gaps)
                },
            );
            assert_eq!(got.rects.len(), 4);
            assert!(got.rects.iter().all(|r| r.width >= 1 && r.height >= 1));
        }
        assert_eq!(
            gaps.around(Rect {
                x: 7,
                y: 7,
                width: 30,
                height: 101
            }),
            Rect {
                x: 36,
                y: 57,
                width: 1,
                height: 1
            }
        );
    }

    #[test]
    fn no_tiles_and_floating_layouts_place_nothing() {
        let (params, memory) = (Params::default(), Memory::default());
        let registry = Registry::builtin();
        let none = registry.arrange(
            LayoutId::MONOCLE,
            &request(&[], &params, &memory, Gaps::default()),
        );
        assert_eq!(none, Arranged::nothing(LayoutId::MONOCLE));
        let windows = tiles(3);
        let floating = registry.arrange(
            LayoutId::FLOATING,
            &request(&windows, &params, &memory, Gaps::default()),
        );
        assert_eq!(floating, Arranged::nothing(LayoutId::FLOATING));
    }

    #[test]
    fn an_unknown_layout_is_tile_and_says_so() -> Result<(), trellis_proto::LayoutIdError> {
        let (params, memory, windows) = (Params::default(), Memory::default(), tiles(2));
        let request = request(&windows, &params, &memory, Gaps::default());
        let registry = Registry::builtin();
        let missing = LayoutId::parse("nonesuch")?;
        let got = registry.arrange(missing, &request);
        assert_eq!(got.problem, Some(LayoutError::Unknown(missing)));
        assert_eq!(got.layout, LayoutId::TILE);
        assert_eq!(got.rects, registry.arrange(LayoutId::TILE, &request).rects);
        // Also from a registry that has nothing at all.
        let bare = Registry::new().arrange(LayoutId::TILE, &request);
        assert_eq!(bare.problem, Some(LayoutError::Unknown(LayoutId::TILE)));
        assert_eq!(bare.rects, got.rects);
        Ok(())
    }

    #[test]
    fn an_answer_that_cannot_be_used_is_replaced_by_tile() -> Result<(), LayoutError> {
        let (params, memory, windows) = (Params::default(), Memory::default(), tiles(2));
        let request = request(&windows, &params, &memory, Gaps::default());
        let good = Rect {
            x: 0,
            y: 28,
            width: 100,
            height: 100,
        };
        let cases = [
            (
                Ok(Placement {
                    rects: vec![good],
                    ..Placement::default()
                }),
                LayoutError::WrongCount {
                    expected: 2,
                    got: 1,
                },
            ),
            (
                Ok(Placement {
                    rects: vec![good; 3],
                    ..Placement::default()
                }),
                LayoutError::WrongCount {
                    expected: 2,
                    got: 3,
                },
            ),
            (
                Ok(Placement {
                    rects: vec![good, Rect { width: 0, ..good }],
                    ..Placement::default()
                }),
                LayoutError::EmptyRect { index: 1 },
            ),
            (
                Ok(Placement {
                    rects: vec![Rect { height: 0, ..good }, good],
                    ..Placement::default()
                }),
                LayoutError::EmptyRect { index: 0 },
            ),
            (
                Ok(Placement {
                    rects: vec![good, Rect { x: 1920, ..good }],
                    ..Placement::default()
                }),
                LayoutError::OffScreen { index: 1 },
            ),
            (
                Err(LayoutError::Refused("not today".to_owned())),
                LayoutError::Refused("not today".to_owned()),
            ),
        ];
        let tile = Registry::builtin().arrange(LayoutId::TILE, &request);
        for (answer, problem) in cases {
            let (registry, id) = registry_with(Fixed("fixed", answer))?;
            let got = registry.arrange(id, &request);
            assert_eq!(got.problem, Some(problem));
            assert_eq!(got.layout, LayoutId::TILE);
            assert_eq!(got.rects, tile.rects);
        }
        Ok(())
    }

    #[test]
    fn a_usable_answer_is_cut_to_the_screen_and_its_extras_are_checked() -> Result<(), LayoutError>
    {
        let (params, windows) = (Params::default(), tiles(2));
        let inside = Rect {
            x: 100,
            y: 100,
            width: 200,
            height: 200,
        };
        let sticking_out = Rect {
            x: 1820,
            y: -50,
            width: 400,
            height: 100,
        };
        let mut heavy = Memory::default();
        heavy.0.insert(
            "blob".to_owned(),
            crate::Value::Text("x".repeat(Memory::MAX_BYTES)),
        );
        let (registry, id) = registry_with(Fixed(
            "fixed",
            Ok(Placement {
                rects: vec![inside, sticking_out],
                top: Some(2),
                memory: Some(heavy),
            }),
        ))?;
        let memory = Memory::default();
        let got = registry.arrange(id, &request(&windows, &params, &memory, Gaps::default()));
        assert_eq!(got.problem, None);
        assert_eq!(got.layout, id);
        assert_eq!(
            got.rects,
            [
                inside,
                Rect {
                    x: 1820,
                    y: 0,
                    width: 100,
                    height: 50
                }
            ]
        );
        assert_eq!(got.top, None, "an index past the windows is dropped");
        assert_eq!(got.memory, None, "memory over the limit is dropped");

        let mut light = Memory::default();
        light
            .0
            .insert("flipped".to_owned(), crate::Value::Bool(true));
        let (registry, id) = registry_with(Fixed(
            "fixed",
            Ok(Placement {
                rects: vec![inside, inside],
                top: Some(1),
                memory: Some(light.clone()),
            }),
        ))?;
        let got = registry.arrange(id, &request(&windows, &params, &memory, Gaps::default()));
        assert_eq!((got.top, got.memory), (Some(1), Some(light)));
        Ok(())
    }

    #[test]
    fn the_layout_sees_clean_parameters_and_a_focus_that_exists() -> Result<(), LayoutError> {
        struct Probe;
        impl Layout for Probe {
            fn info(&self) -> Info {
                Info::new(LayoutId::parse("probe").unwrap_or_default(), "Probe", "?")
            }
            fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
                let ok = input.focused.is_none()
                    && (input.params.master_share - 0.9).abs() < f32::EPSILON
                    && input.params.column_count == 1
                    && input.area.width >= 1
                    && input.output.height >= 1;
                if ok {
                    Ok(Placement {
                        rects: vec![input.area; input.tiles.len()],
                        ..Placement::default()
                    })
                } else {
                    Err(LayoutError::Refused(format!("{input:?}")))
                }
            }
        }
        let mut registry = Registry::new();
        registry.register(Arc::new(Probe))?;
        let params = Params {
            master_share: 3.0,
            column_count: 0,
            ..Params::default()
        };
        let (memory, windows) = (Memory::default(), tiles(2));
        let got = registry.arrange(
            LayoutId::parse("probe").unwrap_or_default(),
            &Request {
                focused: Some(2),
                output: Rect::default(),
                ..request(&windows, &params, &memory, Gaps::default())
            },
        );
        assert_eq!(got.problem, None);
        Ok(())
    }
}
