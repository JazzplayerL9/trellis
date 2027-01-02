//! `tree`: a new window takes half of the tile it opens beside, and everything stays where it is.
//!
//! The rule (Hyprland's `dwindle`: `DwindleAlgorithm.cpp`, BSD-3-Clause, read, no code taken).
//! The area is cut in two, each part perhaps again, and so on: a binary tree with the windows as
//! its leaves.
//! - A new window splits the tile before it in the tiling order; the host puts it behind the
//!   window with the keyboard. It takes the right half of a wide tile, the lower half of a tall one.
//! - When a window goes, what was beside it takes its room. No other tile changes.
//! - Every cut has its own share, which stays with the place and not with the window.
//!
//! # Memory and the tiling order
//! Windows open, close and trade places while another workspace is in view, and nobody tells the
//! layout. So it compares what it remembers with the tiles each time and repairs that
//! (`Tree::follow`). Afterwards **the leaves from left to right are the tiling order**, always:
//! whoever swaps two windows in the order swaps them on the screen, and the shape stays.
//!
//! The tree is remembered as one flat list, cuts before what they cut, so that no number of
//! windows makes it nest too deeply: `["columns", 0.6, window, "rows", 0.5, window, window]`.
//!
//! # A window that is dragged
//! It goes where it is let go of (sway's `seatop_move_tiling.c`, MIT, read, no code taken; those
//! of `KWin` are much the same):
//! - near an edge of another tile, within 30 % of its shorter side: it takes that half of it;
//! - in the middle of one: the two trade places;
//! - within 30 pixels of the edge of the area: it takes that half of everything;
//! - on its own tile: it stays, which is how to change one's mind.
//!
//! # Turning, and choosing a side (Hyprland's `rotatesplit` and `preselect`)
//! - `turn` turns the two parts that the focused window is one of by a quarter: what was left is
//!   at the top, then at the right, and so on. Each part keeps its share.
//! - `side left` (`right`, `up`, `down`) chooses where beside the focused window the next one
//!   opens; the same again takes it back. It counts for one window, then the rule above again.
//!
//! # Differences from Hyprland
//! - There the tile under the pointer is split (by default). Here the one with the keyboard: a
//!   pointer that rests somewhere should not decide.
//! - There the tree is lost when another layout is used for a moment. Here it waits.
//! - There a window can be squeezed below its least size. Here a cut moves for it, and moves back
//!   when there is room again.

use trellis_proto::{LayoutId, Rect};

use crate::geometry::{Axis, Span, first_within, share_px, span_for, split_both};
use crate::registry::Layout;
use crate::types::{
    Change, Edges, Info, Input, LayoutError, Memory, Params, Placement, Tile, Value,
};

/// The `tree` layout; see the [module docs](self).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeLayout;

/// The id of [`TreeLayout`].
pub const TREE: LayoutId = super::id("tree");

/// Where the tree is in [`Memory`].
const KEY: &str = "tree";
/// Where the side chosen for the next window is.
const SIDE_KEY: &str = "side";
/// The sides by name: which way the cut goes, and whether the new window is the first part.
const SIDES: [(&str, (Axis, bool)); 4] = [
    ("left", (Axis::Horizontal, true)),
    ("right", (Axis::Horizontal, false)),
    ("up", (Axis::Vertical, true)),
    ("down", (Axis::Vertical, false)),
];
const COLUMNS: &str = "columns";
const ROWS: &str = "rows";

/// A part of the area.
#[derive(Debug, Clone, PartialEq)]
enum Node {
    /// One window.
    Leaf(u64),
    /// Two parts.
    Cut(Box<Cut>),
}

#[derive(Debug, Clone, PartialEq)]
struct Cut {
    axis: Axis,
    /// The first part's share of the length.
    share: f32,
    first: Node,
    second: Node,
}

/// What a window or a part of the tree can take, across and down.
type Needs = (Span, Span);

const fn along(needs: Needs, axis: Axis) -> Span {
    match axis {
        Axis::Horizontal => needs.0,
        Axis::Vertical => needs.1,
    }
}

const fn length(rect: Rect, axis: Axis) -> u32 {
    match axis {
        Axis::Horizontal => rect.width,
        Axis::Vertical => rect.height,
    }
}

impl Node {
    fn leaves(&self, into: &mut Vec<u64>) {
        match self {
            Self::Leaf(id) => into.push(*id),
            Self::Cut(cut) => {
                cut.first.leaves(into);
                cut.second.leaves(into);
            }
        }
    }

    /// Hands the windows `ids` to the leaves, in order.
    fn deal(&mut self, ids: &mut impl Iterator<Item = u64>) {
        match self {
            Self::Leaf(id) => *id = ids.next().unwrap_or(*id),
            Self::Cut(cut) => {
                cut.first.deal(ids);
                cut.second.deal(ids);
            }
        }
    }

    /// The tree with only the leaves that `keep` wants; what was beside one that goes takes its
    /// room.
    fn only(self, keep: &impl Fn(u64) -> bool) -> Option<Self> {
        match self {
            Self::Leaf(id) => keep(id).then_some(Self::Leaf(id)),
            Self::Cut(cut) => {
                let Cut {
                    axis,
                    share,
                    first,
                    second,
                } = *cut;
                match (first.only(keep), second.only(keep)) {
                    (Some(first), Some(second)) => Some(Self::Cut(Box::new(Cut {
                        axis,
                        share,
                        first,
                        second,
                    }))),
                    (one, other) => one.or(other),
                }
            }
        }
    }

    /// Cuts the leaf `beside` for `new`, which takes the second part or, if `before`, the first.
    fn insert(&mut self, beside: u64, new: u64, before: bool, axis: Axis, share: f32) -> bool {
        match self {
            Self::Leaf(id) if *id == beside => {
                let (first, second) = if before { (new, beside) } else { (beside, new) };
                *self = Self::Cut(Box::new(Cut {
                    axis,
                    share,
                    first: Self::Leaf(first),
                    second: Self::Leaf(second),
                }));
                true
            }
            Self::Leaf(_) => false,
            Self::Cut(cut) => {
                cut.first.insert(beside, new, before, axis, share)
                    || cut.second.insert(beside, new, before, axis, share)
            }
        }
    }

    /// Turns the cut that the leaf `id` is a part of by a quarter, clockwise. `false` if there is
    /// none.
    fn turn(&mut self, id: u64) -> bool {
        let Self::Cut(cut) = self else {
            return false;
        };
        let own = |node: &Self| *node == Self::Leaf(id);
        if !own(&cut.first) && !own(&cut.second) {
            return cut.first.turn(id) || cut.second.turn(id);
        }
        cut.axis = match cut.axis {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => {
                std::mem::swap(&mut cut.first, &mut cut.second);
                cut.share = 1.0 - cut.share;
                Axis::Horizontal
            }
        };
        true
    }

    fn even(&mut self) {
        if let Self::Cut(cut) = self {
            cut.share = 0.5;
            cut.first.even();
            cut.second.even();
        }
    }

    fn needs(&self, of: &impl Fn(u64) -> Needs) -> Needs {
        match self {
            Self::Leaf(id) => of(*id),
            Self::Cut(cut) => {
                let (first, second) = (cut.first.needs(of), cut.second.needs(of));
                match cut.axis {
                    Axis::Horizontal => (first.0.then(second.0), first.1.beside(second.1)),
                    Axis::Vertical => (first.0.beside(second.0), first.1.then(second.1)),
                }
            }
        }
    }

    /// Gives every leaf its rectangle inside `area`.
    fn place(&self, area: Rect, of: &impl Fn(u64) -> Needs, into: &mut Vec<(u64, Rect)>) {
        match self {
            Self::Leaf(id) => into.push((*id, area)),
            Self::Cut(cut) => {
                let (one, other) = cut.parts(area, of);
                cut.first.place(one, of, into);
                cut.second.place(other, of, into);
            }
        }
    }

    fn write(&self, into: &mut Vec<Value>) {
        match self {
            Self::Leaf(id) => into.push(Value::Window(*id)),
            Self::Cut(cut) => {
                let name = match cut.axis {
                    Axis::Horizontal => COLUMNS,
                    Axis::Vertical => ROWS,
                };
                into.push(Value::Text(name.to_owned()));
                into.push(Value::Number(f64::from(cut.share)));
                cut.first.write(into);
                cut.second.write(into);
            }
        }
    }

    /// Reads what [`Self::write`] wrote. From the back: the parts of a cut are there before it.
    fn read(list: &[Value]) -> Option<Self> {
        let mut parts: Vec<Self> = Vec::new();
        let mut share = None;
        for value in list.iter().rev() {
            match (value, share.take()) {
                (Value::Window(id), None) => parts.push(Self::Leaf(*id)),
                (Value::Number(number), None) => share = Some(clean_share(*number)?),
                (Value::Text(name), Some(share)) => {
                    let axis = match name.as_str() {
                        COLUMNS => Axis::Horizontal,
                        ROWS => Axis::Vertical,
                        _ => return None,
                    };
                    let (first, second) = (parts.pop()?, parts.pop()?);
                    parts.push(Self::Cut(Box::new(Cut {
                        axis,
                        share,
                        first,
                        second,
                    })));
                }
                _ => return None,
            }
        }
        let root = parts.pop()?;
        (parts.is_empty() && share.is_none()).then_some(root)
    }

    /// Moves the border nearest to window `id` that lies on its far side (right or below) or its
    /// near side along `axis`, by `by` pixels; where there is none, the one on the other side.
    fn pull(
        &mut self,
        id: u64,
        (axis, far, by): (Axis, bool, i32),
        area: Rect,
        of: &impl Fn(u64) -> Needs,
    ) -> bool {
        self.pull_side(id, (axis, far, by), area, of) == Some(true)
            || self.pull_side(id, (axis, !far, by), area, of) == Some(true)
    }

    /// `None` if `id` is not in here, else whether a border was found.
    fn pull_side(
        &mut self,
        id: u64,
        (axis, far, by): (Axis, bool, i32),
        area: Rect,
        of: &impl Fn(u64) -> Needs,
    ) -> Option<bool> {
        let cut = match self {
            Self::Leaf(own) => return (*own == id).then_some(false),
            Self::Cut(cut) => cut,
        };
        let (one, other) = cut.parts(area, of);
        let in_first = cut.first.pull_side(id, (axis, far, by), one, of);
        let found = in_first.or_else(|| cut.second.pull_side(id, (axis, far, by), other, of))?;
        if found || cut.axis != axis || in_first.is_some() != far {
            return Some(found);
        }
        let all = f64::from(length(area, axis).max(1));
        let wanted = (f64::from(length(one, axis)) + f64::from(by)) / all;
        cut.share = clean_share(wanted).unwrap_or(cut.share);
        Some(true)
    }
}

impl Cut {
    /// The two parts of `area`: by the share, or as near to it as both can be.
    fn parts(&self, area: Rect, of: &impl Fn(u64) -> Needs) -> (Rect, Rect) {
        let length = length(area, self.axis);
        let (own, other) = (
            along(self.first.needs(of), self.axis),
            along(self.second.needs(of), self.axis),
        );
        let wanted = share_px(length, self.share);
        let first = if own.least.saturating_add(other.least) > length {
            // Not enough for both: by what each needs.
            let both = f64::from(own.least) + f64::from(other.least);
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a share between 0 and 1; its last digits do not matter"
            )]
            let share = (f64::from(own.least) / both) as f32;
            share_px(length, share)
        } else {
            first_within(length, wanted, own, other)
        };
        split_both(area, self.axis, first)
    }
}

/// `share` within its limits, `None` if it is no number.
fn clean_share(share: f64) -> Option<f32> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a share between 0 and 1; its last digits do not matter"
    )]
    let share = share as f32;
    let (least, most) = Params::SHARE_RANGE;
    share.is_finite().then(|| share.clamp(least, most))
}

/// What is remembered, made to fit the windows there are.
struct Tree {
    root: Option<Node>,
    /// The side chosen for the next window, one of [`SIDES`].
    side: Option<&'static str>,
}

impl Tree {
    fn remembered(memory: &Memory) -> Self {
        let root = match memory.0.get(KEY) {
            Some(Value::List(list)) => Node::read(list),
            _ => None,
        };
        // Each window once: a file could say anything.
        let root = root.filter(|root| {
            let mut ids = Vec::new();
            root.leaves(&mut ids);
            let count = ids.len();
            ids.sort_unstable();
            ids.dedup();
            ids.len() == count
        });
        let side = memory.0.get(SIDE_KEY).and_then(Value::as_text);
        let side = SIDES.iter().find(|(name, _)| Some(*name) == side);
        Self {
            root,
            side: side.map(|(name, _)| *name),
        }
    }

    /// Makes the leaves the tiles of `input`, in their order:
    /// 1. a window in the place of one that is gone gets its leaf (another tab of a group);
    /// 2. others that are gone give their room to what is beside them;
    /// 3. the windows that stay are dealt out in tiling order, so two that were swapped trade
    ///    places and the shape stays;
    /// 4. each new one splits the tile before it, or the one after it if it comes first.
    fn follow(&mut self, input: &Input<'_>, of: &impl Fn(u64) -> Needs) {
        let ids: Vec<u64> = input.tiles.iter().map(|tile| tile.id).collect();
        let mut had = Vec::new();
        if let Some(root) = &self.root {
            root.leaves(&mut had);
        }
        if had == ids {
            return;
        }
        if had.len() == ids.len() {
            let renamed: Vec<u64> = had
                .iter()
                .zip(&ids)
                .map(|(old, new)| {
                    if ids.contains(old) || had.contains(new) {
                        *old
                    } else {
                        *new
                    }
                })
                .collect();
            if let Some(root) = &mut self.root {
                root.deal(&mut renamed.iter().copied());
            }
            had = renamed;
        }
        self.root = self
            .root
            .take()
            .and_then(|root| root.only(&|id| ids.contains(&id)));
        if let Some(root) = &mut self.root {
            root.deal(&mut ids.iter().copied().filter(|id| had.contains(id)));
        }
        let mut before = None;
        for (at, id) in ids.iter().copied().enumerate() {
            if !had.contains(&id) {
                let next = ids.iter().skip(at).copied().find(|id| had.contains(id));
                self.add(id, before, next, input, of);
            }
            before = Some(id);
        }
    }

    fn add(
        &mut self,
        id: u64,
        before: Option<u64>,
        next: Option<u64>,
        input: &Input<'_>,
        of: &impl Fn(u64) -> Needs,
    ) {
        let chosen = self.side.take().and_then(side_called);
        // The host puts it on the right side of the one with the keyboard in the tiling order.
        let chosen = match chosen {
            Some((axis, true)) => next.map(|beside| (beside, axis, true)),
            Some((axis, false)) => before.map(|beside| (beside, axis, false)),
            None => None,
        };
        let beside = chosen.map(|(beside, ..)| beside).or(before).or(next);
        let Some((root, beside)) = self.root.as_mut().zip(beside) else {
            self.root = Some(Node::Leaf(id));
            return;
        };
        let mut places = Vec::new();
        root.place(input.area, of, &mut places);
        let tile = places.iter().find(|(own, _)| *own == beside);
        let tile = tile.map_or(input.area, |(_, rect)| *rect);
        let (axis, first) = match chosen {
            Some((_, axis, first)) => (axis, first),
            None if tile.width >= tile.height => (Axis::Horizontal, before.is_none()),
            None => (Axis::Vertical, before.is_none()),
        };
        // The first cut is between the main window and the others, as in every other layout.
        let share = if matches!(root, Node::Leaf(_)) {
            input.params.master_share
        } else {
            0.5
        };
        // On the side that was chosen it is the one that was there that stays the main window.
        let share = if first && chosen.is_some() {
            1.0 - share
        } else {
            share
        };
        root.insert(beside, id, first, axis, share);
    }

    fn memory(&self) -> Memory {
        let mut memory = Memory::default();
        if let Some(root) = &self.root {
            let mut list = Vec::new();
            root.write(&mut list);
            memory.0.insert(KEY.to_owned(), Value::List(list));
            if let Some(side) = self.side {
                let side = Value::Text(side.to_owned());
                memory.0.insert(SIDE_KEY.to_owned(), side);
            }
        }
        memory
    }
}

fn side_called(name: &str) -> Option<(Axis, bool)> {
    let side = SIDES.iter().find(|(own, _)| *own == name);
    side.map(|(_, side)| *side)
}

/// What each window of `tiles` can take.
fn needs_of(tiles: &[Tile]) -> impl Fn(u64) -> Needs {
    let all: std::collections::HashMap<u64, Needs> = tiles
        .iter()
        .map(|tile| {
            let span = |axis| {
                let span = span_for(axis, [tile]);
                Span {
                    least: span.least.max(1),
                    ..span
                }
            };
            (tile.id, (span(Axis::Horizontal), span(Axis::Vertical)))
        })
        .collect();
    move |id| all.get(&id).copied().unwrap_or_default()
}

/// How near to an edge of a tile a window is let go of to take that side: a share of the tile's
/// shorter side (sway's).
const SIDE: f64 = 0.3;
/// The same for the edge of the area, in pixels (sway's).
const BORDER: f64 = 30.0;

/// The edge of `rect` that `to` is nearest to, if that is nearer than `within`: which way the cut
/// goes, and whether it is the first of the two sides.
fn side_at(rect: Rect, to: (i32, i32), within: f64) -> Option<(Axis, bool)> {
    let far = |start: i32, length: u32| f64::from(start) + f64::from(length);
    let (x, y) = (f64::from(to.0), f64::from(to.1));
    [
        (x - f64::from(rect.x), (Axis::Horizontal, true)),
        (far(rect.x, rect.width) - x, (Axis::Horizontal, false)),
        (y - f64::from(rect.y), (Axis::Vertical, true)),
        (far(rect.y, rect.height) - y, (Axis::Vertical, false)),
    ]
    .into_iter()
    .filter(|(distance, _)| *distance < within)
    .min_by(|one, other| one.0.total_cmp(&other.0))
    .map(|(_, side)| side)
}

fn holds(rect: Rect, at: (i32, i32)) -> bool {
    let within = |at: i32, start: i32, length: u32| {
        at >= start && i64::from(at) < i64::from(start).saturating_add(i64::from(length))
    };
    within(at.0, rect.x, rect.width) && within(at.1, rect.y, rect.height)
}

impl Layout for TreeLayout {
    fn info(&self) -> Info {
        Info::new(TREE, "Tree: a new window halves the one in use", "[Y]").with_memory()
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let of = needs_of(input.tiles);
        let mut tree = Tree::remembered(input.memory);
        tree.follow(input, &of);
        let mut places = Vec::with_capacity(input.tiles.len());
        if let Some(root) = &tree.root {
            root.place(input.area, &of, &mut places);
        }
        let memory = tree.memory();
        Ok(Placement {
            // In tiling order, as the leaves are.
            rects: places.into_iter().map(|(_, rect)| rect).collect(),
            memory: (memory != *input.memory).then_some(memory),
            ..Placement::default()
        })
    }

    /// `even` makes both parts of every cut equal; `main +0.05` moves the first cut, which is the
    /// border of the main window. `turn` and `side left`: see the [module docs](self).
    fn message(&self, input: &Input<'_>, text: &str) -> Result<Option<Change>, LayoutError> {
        let of = needs_of(input.tiles);
        let mut tree = Tree::remembered(input.memory);
        tree.follow(input, &of);
        let before = tree.memory();
        let refused = || LayoutError::Refused(format!("the tree layout does not know `{text}`"));
        let words: Vec<&str> = text.split_whitespace().collect();
        match words.as_slice() {
            ["even"] => {
                if let Some(root) = &mut tree.root {
                    root.even();
                }
            }
            ["main", by] => {
                let by: f64 = by.parse().map_err(|_| refused())?;
                if let Some(Node::Cut(cut)) = &mut tree.root {
                    let share = clean_share(f64::from(cut.share) + by).ok_or_else(refused)?;
                    cut.share = share;
                }
            }
            ["turn"] => {
                let focused = input.focused.and_then(|at| input.tiles.get(at));
                if let Some((root, tile)) = tree.root.as_mut().zip(focused) {
                    root.turn(tile.id);
                }
            }
            ["side", name] => {
                let (name, _) = SIDES
                    .iter()
                    .find(|(own, _)| own == name)
                    .ok_or_else(refused)?;
                tree.side = (tree.side != Some(*name)).then_some(*name);
            }
            _ => return Err(refused()),
        }
        let memory = tree.memory();
        let mut order = Vec::new();
        if let Some(root) = &tree.root {
            root.leaves(&mut order);
        }
        Ok((memory != before).then(|| Change {
            order: Some(order),
            memory: Some(memory),
            ..Change::default()
        }))
    }

    fn next_before(&self, memory: &Memory) -> Option<bool> {
        let (_, before) = side_called(Tree::remembered(memory).side?)?;
        Some(before)
    }

    fn drop_at(&self, input: &Input<'_>, at: usize, to: (i32, i32)) -> Option<Change> {
        let dragged = input.tiles.get(at)?.id;
        let of = needs_of(input.tiles);
        let mut tree = Tree::remembered(input.memory);
        tree.follow(input, &of);
        let mut root = tree.root.take()?;
        let mut places = Vec::new();
        root.place(input.area, &of, &mut places);
        let &(target, tile) = places.iter().find(|(_, rect)| holds(*rect, to))?;
        if target == dragged {
            return None;
        }
        let shorter = f64::from(tile.width.min(tile.height));
        if let Some((axis, before)) = side_at(input.area, to, BORDER) {
            let rest = root.only(&|id| id != dragged)?;
            let own = Node::Leaf(dragged);
            let (first, second) = if before { (own, rest) } else { (rest, own) };
            root = Node::Cut(Box::new(Cut {
                axis,
                share: 0.5,
                first,
                second,
            }));
        } else if let Some((axis, before)) = side_at(tile, to, shorter * SIDE) {
            root = root.only(&|id| id != dragged)?;
            root.insert(target, dragged, before, axis, 0.5);
        } else {
            let traded = places.iter().map(|(id, _)| match *id {
                id if id == dragged => target,
                id if id == target => dragged,
                id => id,
            });
            root.deal(&mut traded.collect::<Vec<_>>().into_iter());
        }
        let mut order = Vec::with_capacity(places.len());
        root.leaves(&mut order);
        tree.root = Some(root);
        Some(Change {
            order: Some(order),
            memory: Some(tree.memory()),
            ..Change::default()
        })
    }

    fn resize(&self, input: &Input<'_>, at: usize, edges: Edges, by: (i32, i32)) -> Option<Change> {
        let id = input.tiles.get(at)?.id;
        let of = needs_of(input.tiles);
        let mut tree = Tree::remembered(input.memory);
        tree.follow(input, &of);
        let root = tree.root.as_mut()?;
        let mut moved = false;
        for (near, far, axis, by) in [
            (edges.left, edges.right, Axis::Horizontal, by.0),
            (edges.top, edges.bottom, Axis::Vertical, by.1),
        ] {
            if near != far {
                moved |= root.pull(id, (axis, far, by), input.area, &of);
            }
        }
        moved.then(|| Change {
            memory: Some(tree.memory()),
            ..Change::default()
        })
    }
}

#[cfg(test)]
mod tests;
