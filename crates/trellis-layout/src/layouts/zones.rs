//! `zones`: fixed areas of the screen that windows are put into.
//!
//! Every other layout shares the screen among the windows there are. Here the areas are there
//! first, and one without a window stays free. It is for wide screens, and for people who want
//! the same program in the same place all day.
//!
//! # Rules
//! - A new window takes the first empty zone. If none is empty it goes into the zone of the
//!   window before it in the tiling order; the host puts it behind the one with the keyboard.
//! - Windows in one zone share it, one after the other along its longer side.
//! - A window that closes leaves its zone empty. Nothing else moves.
//! - Two windows that trade places in the tiling order trade zones.
//! - Let go of in another zone, a window goes there. On the middle of a window it trades places
//!   with it; nearer to an edge it shares the zone, in front of it or behind it.
//! - `move left` (`right`, `up`, `down`) takes the window with the keyboard to the zone on that
//!   side if it is empty. Otherwise the host trades two windows, as in every layout.
//! - If a set has fewer zones than before, the windows of those that are gone go to the last one.
//! - A zone keeps its size: a window that needs more sticks out.
//!
//! # Memory and the tiling order
//! The memory has a list of windows for each zone, and the tiling order of the last time. By that
//! the layout knows two that were traded from one that is new: the order of the zones says
//! nothing about when a window came.
//!
//! # Research
//! - **`KWin`** (GPL, behaviour only): three columns of 25, 50 and 25 percent to begin with, and
//!   zones in parts of the screen, not pixels. There several windows of a zone lie on top of each
//!   other; here they share it, because nothing would show that there are more.

use trellis_proto::{LayoutId, Rect};

pub mod edit;

use super::{in_place_of_gone, tree};
use crate::geometry::{Axis, stack_tiles};
use crate::registry::Layout;
use crate::types::{Change, Info, Input, LayoutError, Memory, Placement, Tile, Value};

/// The id of the built-in set.
pub const ZONES: LayoutId = super::id("zones");

/// The most zones in a set.
pub const MAX_ZONES: usize = 32;
/// The smallest part of a side that a zone may take, in percent.
const LEAST: f32 = 1.0;
/// How far a set that somebody wrote by hand may be off, in percent: three times 33.34.
const SLACK: f32 = 0.1;

const PLACES_KEY: &str = "zones";
const ORDER_KEY: &str = "order";

/// An area, in percent of the work area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    /// From the left.
    pub x: f32,
    /// From the top.
    pub y: f32,
    /// The width.
    pub w: f32,
    /// The height.
    pub h: f32,
}

impl Zone {
    fn is_usable(self) -> bool {
        let side = |start: f32, length: f32| {
            start >= 0.0 && length >= LEAST && start + length <= 100.0 + SLACK
        };
        // Not true of what is no number.
        side(self.x, self.w) && side(self.y, self.h)
    }

    fn overlaps(self, other: Self) -> bool {
        let along = |a: f32, a_length: f32, b: f32, b_length: f32| {
            a + a_length > b + SLACK && b + b_length > a + SLACK
        };
        along(self.x, self.w, other.x, other.w) && along(self.y, self.h, other.y, other.h)
    }

    fn inside(self, area: Rect) -> Rect {
        let (x, width) = part(area.x, area.width, self.x, self.w);
        let (y, height) = part(area.y, area.height, self.y, self.h);
        Rect {
            x,
            y,
            width,
            height,
        }
    }
}

/// The pixels from `at` percent on, `size` percent long. Both edges are rounded by themselves, so
/// that zones that touch have no gap between them.
fn part(start: i32, length: u32, at: f32, size: f32) -> (i32, u32) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded, and no more than a side of the screen"
    )]
    let edge = |percent: f32| {
        (f64::from(length) * f64::from(percent.clamp(0.0, 100.0)) / 100.0).round() as i64
    };
    let (near, far) = (edge(at), edge(at + size));
    let near = near.min(i64::from(length).saturating_sub(1)).max(0);
    let size = far.saturating_sub(near).max(1);
    (
        start.saturating_add(i32::try_from(near).unwrap_or(i32::MAX)),
        u32::try_from(size).unwrap_or(u32::MAX),
    )
}

/// A set of zones as a layout; see the [module docs](self).
#[derive(Debug, Clone, PartialEq)]
pub struct Zones {
    id: LayoutId,
    name: String,
    areas: Vec<Zone>,
    /// Some lie over others, so the window with the keyboard has to be on top.
    overlap: bool,
}

impl Default for Zones {
    fn default() -> Self {
        let column = |x, w| Zone {
            x,
            y: 0.0,
            w,
            h: 100.0,
        };
        Self {
            id: ZONES,
            name: "Zones: three fixed places, the middle one wide".to_owned(),
            areas: vec![column(0.0, 25.0), column(25.0, 50.0), column(75.0, 25.0)],
            overlap: false,
        }
    }
}

/// Where the windows are: one list for each zone.
struct Places {
    zones: Vec<Vec<u64>>,
    /// The tiling order.
    order: Vec<u64>,
}

impl Zones {
    /// The layout `id` with these zones. Holes between them are allowed, and that they overlap.
    ///
    /// # Errors
    /// In words for the user, if there are none or too many, or one is not on the screen.
    pub fn new(id: LayoutId, name: &str, zones: Vec<Zone>) -> Result<Self, String> {
        if zones.is_empty() || zones.len() > MAX_ZONES {
            return Err(format!("it needs 1 to {MAX_ZONES} zones"));
        }
        if let Some(at) = zones.iter().position(|zone| !zone.is_usable()) {
            return Err(format!(
                "zone {} is not inside the screen: x + w and y + h go from 0 to 100",
                at.saturating_add(1)
            ));
        }
        let mut rest = zones.as_slice();
        let mut overlap = false;
        while let Some((first, others)) = rest.split_first() {
            overlap |= others.iter().any(|other| first.overlaps(*other));
            rest = others;
        }
        Ok(Self {
            id,
            name: name.to_owned(),
            areas: zones,
            overlap,
        })
    }

    /// The zones, in the order windows take them.
    #[must_use]
    pub fn zones(&self) -> &[Zone] {
        &self.areas
    }

    /// What the menu calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    fn places(&self, input: &Input<'_>) -> Places {
        let ids: Vec<u64> = input.tiles.iter().map(|tile| tile.id).collect();
        let mut places = Places::remembered(input.memory, self.areas.len());
        places.follow(&ids);
        places
    }

    /// The rectangle of each window, by zone.
    fn rects(&self, places: &Places, input: &Input<'_>) -> Vec<(u64, Rect)> {
        let mut all = Vec::with_capacity(input.tiles.len());
        for (zone, ids) in self.areas.iter().zip(&places.zones) {
            let tiles: Vec<&Tile> = ids
                .iter()
                .filter_map(|id| input.tiles.iter().find(|tile| tile.id == *id))
                .collect();
            let rect = zone.inside(input.area);
            let rects = stack_tiles(rect, longer(rect), tiles.iter().copied());
            all.extend(tiles.iter().map(|tile| tile.id).zip(rects));
        }
        all
    }

    /// The zone next to `from` on a side: the nearest, and of those the one beside most of it.
    fn beside(&self, from: usize, axis: Axis, before: bool) -> Option<usize> {
        let span = |zone: &Zone, axis| match axis {
            Axis::Horizontal => (zone.x, zone.x + zone.w),
            Axis::Vertical => (zone.y, zone.y + zone.h),
        };
        let across = match axis {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => Axis::Horizontal,
        };
        let own = self.areas.get(from)?;
        let (near, far) = span(own, axis);
        let (low, high) = span(own, across);
        self.areas
            .iter()
            .enumerate()
            .filter_map(|(at, zone)| {
                let (start, end) = span(zone, axis);
                let away = if before { near - end } else { start - far };
                let (top, bottom) = span(zone, across);
                let shared = high.min(bottom) - low.max(top);
                (at != from && away >= -SLACK && shared > SLACK).then_some((at, away, shared))
            })
            .min_by(|one, other| one.1.total_cmp(&other.1).then(other.2.total_cmp(&one.2)))
            .map(|(at, ..)| at)
    }
}

const fn longer(rect: Rect) -> Axis {
    if rect.width >= rect.height {
        Axis::Horizontal
    } else {
        Axis::Vertical
    }
}

impl Places {
    fn remembered(memory: &Memory, count: usize) -> Self {
        let windows = |value: &Value| match value {
            Value::List(items) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Window(id) => Some(*id),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let lists: Vec<Vec<u64>> = match memory.0.get(PLACES_KEY) {
            Some(Value::List(lists)) => lists.iter().map(windows).collect(),
            _ => Vec::new(),
        };
        let mut zones = vec![Vec::new(); count];
        // Each window once: a file could say anything.
        let mut seen = std::collections::HashSet::new();
        for (at, list) in lists.into_iter().enumerate() {
            if let Some(zone) = zones.get_mut(at.min(count.saturating_sub(1))) {
                zone.extend(list.into_iter().filter(|id| seen.insert(*id)));
            }
        }
        let mut order = memory.0.get(ORDER_KEY).map(windows).unwrap_or_default();
        order.retain(|id| seen.remove(id));
        // What has a zone and no place in the order would be lost.
        order.extend(zones.iter().flatten().filter(|id| seen.contains(id)));
        Self { zones, order }
    }

    /// Makes the windows those of `ids`; see the [module docs](self).
    fn follow(&mut self, ids: &[u64]) {
        let renamed = in_place_of_gone(&self.order, ids);
        self.rename(&renamed);
        let there = |id: &u64| ids.contains(id);
        for zone in &mut self.zones {
            zone.retain(there);
        }
        self.order.retain(there);
        let now: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| self.order.contains(id))
            .collect();
        self.rename(&now);
        for (at, id) in ids.iter().copied().enumerate() {
            if self.order.contains(&id) {
                continue;
            }
            let before = at.checked_sub(1).and_then(|at| ids.get(at));
            let before = before.and_then(|before| self.place_of(*before));
            let empty = self.zones.iter().position(Vec::is_empty);
            let (zone, slot) = match (empty, before) {
                (Some(empty), _) => (empty, 0),
                (None, Some((zone, slot))) => (zone, slot.saturating_add(1)),
                (None, None) => (0, 0),
            };
            self.put(id, zone, slot);
            self.order.push(id);
        }
        self.order = ids.to_vec();
    }

    /// Gives the place of each window in the order to the one that `names` has there.
    fn rename(&mut self, names: &[u64]) {
        for id in self.zones.iter_mut().flatten() {
            let at = self.order.iter().position(|own| own == id);
            if let Some(name) = at.and_then(|at| names.get(at)) {
                *id = *name;
            }
        }
        self.order = names.to_vec();
    }

    /// The zone of a window, and its place there.
    fn place_of(&self, id: u64) -> Option<(usize, usize)> {
        let mut zones = self.zones.iter().enumerate();
        zones.find_map(|(at, zone)| Some((at, zone.iter().position(|own| *own == id)?)))
    }

    fn put(&mut self, id: u64, zone: usize, slot: usize) {
        for other in &mut self.zones {
            other.retain(|own| *own != id);
        }
        if let Some(zone) = self.zones.get_mut(zone) {
            zone.insert(slot.min(zone.len()), id);
        }
    }

    fn memory(&self) -> Memory {
        if self.order.is_empty() {
            return Memory::default();
        }
        let list = |ids: &Vec<u64>| Value::List(ids.iter().copied().map(Value::Window).collect());
        let zones = Value::List(self.zones.iter().map(list).collect());
        Memory(
            [
                (PLACES_KEY.to_owned(), zones),
                (ORDER_KEY.to_owned(), list(&self.order)),
            ]
            .into(),
        )
    }

    fn change(self) -> Change {
        Change {
            memory: Some(self.memory()),
            order: Some(self.order),
            ..Change::default()
        }
    }
}

impl Layout for Zones {
    fn info(&self) -> Info {
        let info = Info::new(self.id, &self.name, "[Z]").with_memory();
        if self.overlap {
            info.with_focus()
        } else {
            info
        }
    }

    fn arrange(&self, input: &Input<'_>) -> Result<Placement, LayoutError> {
        let places = self.places(input);
        let all = self.rects(&places, input);
        let rect_of = |tile: &Tile| all.iter().find(|(id, _)| *id == tile.id).map(|own| own.1);
        let rects: Option<Vec<Rect>> = input.tiles.iter().map(rect_of).collect();
        let memory = places.memory();
        Ok(Placement {
            rects: rects.ok_or_else(|| LayoutError::Refused("a window has no zone".to_owned()))?,
            top: input.focused.filter(|_| self.overlap),
            memory: (memory != *input.memory).then_some(memory),
        })
    }

    fn message(&self, input: &Input<'_>, text: &str) -> Result<Option<Change>, LayoutError> {
        let side = text.strip_prefix("move ").and_then(tree::side_called);
        let Some((axis, before)) = side else {
            return Err(LayoutError::Refused(format!("zones do not know `{text}`")));
        };
        let Some(tile) = input.focused.and_then(|at| input.tiles.get(at)) else {
            return Ok(None);
        };
        let mut places = self.places(input);
        let Some((own, slot)) = places.place_of(tile.id) else {
            return Ok(None);
        };
        let along = self
            .areas
            .get(own)
            .map(|zone| longer(zone.inside(input.area)));
        let count = places.zones.get(own).map_or(0, Vec::len);
        let has_neighbour = along == Some(axis)
            && if before {
                slot > 0
            } else {
                slot.saturating_add(1) < count
            };
        let empty = |at: &usize| places.zones.get(*at).is_some_and(Vec::is_empty);
        let to = self.beside(own, axis, before).filter(empty);
        let Some(to) = to.filter(|_| !has_neighbour) else {
            return Ok(None);
        };
        places.put(tile.id, to, 0);
        Ok(Some(places.change()))
    }

    fn drop_at(&self, input: &Input<'_>, at: usize, to: (i32, i32)) -> Option<Change> {
        let dragged = input.tiles.get(at)?.id;
        let mut places = self.places(input);
        // The smallest, where some lie over others.
        let (zone, rect) = self
            .areas
            .iter()
            .map(|zone| zone.inside(input.area))
            .enumerate()
            .filter(|(_, rect)| tree::holds(*rect, to))
            .min_by_key(|(_, rect)| u64::from(rect.width).saturating_mul(u64::from(rect.height)))?;
        if places.zones.get(zone)?.is_empty() {
            places.put(dragged, zone, 0);
            return Some(places.change());
        }
        let all = self.rects(&places, input);
        let (target, tile) = all.into_iter().find(|(id, rect)| {
            places.place_of(*id).is_some_and(|own| own.0 == zone) && tree::holds(*rect, to)
        })?;
        if target == dragged {
            return None;
        }
        let axis = longer(rect);
        let side = tree::side_at(tile, to, tree::near_edge(tile)).filter(|side| side.0 == axis);
        if let Some((_, before)) = side {
            places.put(dragged, usize::MAX, 0);
            let (_, slot) = places.place_of(target)?;
            places.put(dragged, zone, slot.saturating_add(usize::from(!before)));
        } else {
            for id in places.zones.iter_mut().flatten() {
                *id = match *id {
                    id if id == dragged => target,
                    id if id == target => dragged,
                    id => id,
                };
            }
        }
        Some(places.change())
    }
}

#[cfg(test)]
mod tests;
