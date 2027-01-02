//! What resizing asks of the layout: dragging with the mouse, and the keys that do the same.
//!
//! The geometry is worked out by `trellis-pointer` and the drag itself lives in the Wayland
//! frontend (`wayland_headless::pointer_drag`); this part only answers and applies.

//!
//! # Research (Rule #0; behaviour only)
//! - **Hyprland** (`MasterAlgorithm.cpp`): any edge of any tile can be dragged, and the size
//!   belongs to the window. Taken over, also that the edge next to the pointer is meant.
//! - **Awesome** (`client.lua`, `setwfact`): the size belongs to the place, so that swapping two
//!   windows changes no size. Taken over for swapping.
//! - **Hyprland** (`resizeTarget` of both layouts, read 2026-12-31): a key moves the border the
//!   way its arrow points, as the mouse would, whichever side of it the window is on. Taken over,
//!   also for the last tile of a column, where Hyprland's arrow makes the tile larger instead.
//! - **i3** and **sway** (`resize`): the right and down arrows make a window larger, the others
//!   smaller. Followed until 2026-12-31: right of a border that moves it against the arrow, which
//!   felt backwards. Kept for floating windows, whose right and lower edges move.

use trellis_layout::{Axis, MasterAt};
use trellis_pointer::{Edges, split_ratio};
use trellis_proto::Rect;

use super::{CompositorCore, ManagedOutput};
use crate::direction::Direction;

/// What a key changes a size by, as a part of the screen. As `Super+H` and `Super+L` do.
const KEY_STEP: f32 = 0.05;
/// The smallest a floating window is made with the keys.
const LEAST_BY_KEYS: u32 = 80;

/// The borders between tiles that a drag holds; see [`CompositorCore::grip_tile`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileGrip {
    window: u64,
    /// Where the pointer was.
    from: (f64, f64),
    master: Option<MasterGrip>,
    pair: Option<PairGrip>,
    /// The borders of a layout that keeps its own ([`CompositorCore::hold_borders`]).
    own: trellis_layout::Edges,
}

/// The border of the master area.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MasterGrip {
    share: f32,
    axis: Axis,
    /// The pixels the whole share stands for.
    length: u32,
    /// The master area grows to the left or upwards.
    reversed: bool,
}

/// The border between two tiles of a row or column.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PairGrip {
    axis: Axis,
    first: u64,
    second: u64,
    weights: (f32, f32),
    /// Of both together.
    length: u32,
}

impl TileGrip {
    /// Whether a border moves sideways, and whether one moves up and down.
    #[must_use]
    pub fn moves(&self) -> (bool, bool) {
        let along = |axis| {
            self.master.is_some_and(|grip| grip.axis == axis)
                || self.pair.is_some_and(|grip| grip.axis == axis)
        };
        (
            along(Axis::Horizontal) || self.own.left || self.own.right,
            along(Axis::Vertical) || self.own.top || self.own.bottom,
        )
    }
}

impl CompositorCore {
    /// The usable area of the output window `id` is on: without bars.
    #[must_use]
    pub fn work_area_of(&self, id: u64) -> Option<Rect> {
        let out = self.outputs.get(&self.windows.get(&id)?.output)?;
        Some(self.work_area_for(out.geometry, out.insets))
    }

    /// The part of the focused screen that windows are laid out in.
    #[must_use]
    pub fn focused_work_area(&self) -> Option<Rect> {
        let out = self.outputs.get(self.focused_output.as_ref()?)?;
        Some(self.work_area_for(out.geometry, out.insets))
    }

    /// Whether window `id` is a tile among others on screen that could take its place. The
    /// floating layout has none, and the layouts that show one window at a time neither.
    fn is_shown_tile(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|win| {
            !win.floating
                && win.windowed.is_none()
                && self.is_on_display(id)
                && self
                    .outputs
                    .get(&win.output)
                    .and_then(|out| self.layout_info(out.layout))
                    .is_some_and(|info| !info.floating && !info.single)
        })
    }

    /// The place of window `id` if it is a tile among others on screen.
    pub(crate) fn tile_place(&self, id: u64) -> Option<Rect> {
        self.is_shown_tile(id).then(|| self.place_of(id)).flatten()
    }

    /// Swaps the places of two tiles on the same output. `false`, changing nothing, if either
    /// is not a tile on screen or the layout shows only one window at a time.
    pub fn swap_tiles(&mut self, one: u64, other: u64) -> bool {
        let output = |id: u64| self.windows.get(&id).map(|win| win.output.as_str());
        if one == other
            || output(one) != output(other)
            || !self.is_shown_tile(one)
            || !self.is_shown_tile(other)
        {
            return false;
        }
        let place = |id: u64| self.window_order.iter().position(|&w| w == id);
        let (Some(a), Some(b)) = (place(one), place(other)) else {
            return false;
        };
        self.window_order.swap(a, b);
        // The sizes stay where they are.
        let (ours, theirs) = (self.tile_share(one), self.tile_share(other));
        self.set_weight(one, theirs);
        self.set_weight(other, ours);
        self.relayout_all();
        true
    }

    /// What a drag that takes tile `id` at `edges`, with the pointer at `at`, resizes. An edge
    /// that has nothing beside it stands for the opposite one, and if only one border can move,
    /// that is the one, wherever the tile was taken. `None` if the tile has no such border.
    #[must_use]
    pub fn grip_tile(&mut self, id: u64, edges: Edges, at: (f64, f64)) -> Option<TileGrip> {
        if !self.is_shown_tile(id) {
            return None;
        }
        if let Some(own) = self.grip_own(id, edges, at) {
            return Some(own);
        }
        let out = self.outputs.get(&self.windows.get(&id)?.output)?;
        let info = self.layout_info(out.layout)?;
        let across = |axis| match axis {
            Axis::Horizontal => edges.left() || edges.right(),
            Axis::Vertical => edges.top() || edges.bottom(),
        };
        let master = self.grip_master(out, info.master, at);
        let pair = info
            .shares
            .filter(|&axis| master.is_none() || across(axis))
            .and_then(|axis| self.grip_pair(id, axis, edges));
        let master = master.filter(|master| pair.is_none() || across(master.axis));
        (master.is_some() || pair.is_some()).then_some(TileGrip {
            window: id,
            from: at,
            master,
            pair,
            own: trellis_layout::Edges::default(),
        })
    }

    /// [`Self::grip_tile`] for a layout that remembers where its borders are.
    fn grip_own(&mut self, id: u64, edges: Edges, at: (f64, f64)) -> Option<TileGrip> {
        if !self.layout_remembers(id) {
            return None;
        }
        let none = trellis_layout::Edges::default();
        let wanted = trellis_layout::Edges {
            left: edges.left(),
            right: edges.right(),
            top: edges.top(),
            bottom: edges.bottom(),
        };
        let mut own = self.hold_borders(id, wanted);
        if own == none {
            // Only the other direction has a border: then that is the one.
            let (right, bottom) = (!wanted.left, !wanted.top);
            let all = trellis_layout::Edges {
                left: !right,
                right,
                top: !bottom,
                bottom,
            };
            own = self.hold_borders(id, all);
        }
        (own != none).then_some(TileGrip {
            window: id,
            from: at,
            master: None,
            pair: None,
            own,
        })
    }

    /// The border of the master area of `out`, if there is something on both sides of it.
    fn grip_master(
        &self,
        out: &ManagedOutput,
        place: Option<MasterAt>,
        at: (f64, f64),
    ) -> Option<MasterGrip> {
        let tiles = self
            .windows
            .keys()
            .filter(|&&id| self.is_shown_tile(id) && self.is_on(id, &out.name))
            .count();
        let others = tiles.checked_sub(usize::from(out.nmaster))?;
        if others == 0 {
            return None;
        }
        // What the layout divides: the area `trellis-layout` tiles before it takes the gaps
        // off, so the border follows the pointer.
        let tiling = &self.config.tiling;
        let gaps = trellis_layout::Gaps {
            inner: tiling.inner_gap_px,
            outer: tiling.outer_gap_px,
        };
        let area = gaps.area(self.work_area_for(out.geometry, out.insets));
        let middle = f64::from(area.width).mul_add(0.5, f64::from(area.x));
        let (axis, length, reversed) = match place? {
            MasterAt::Middle if others > 1 => (Axis::Horizontal, area.width / 2, at.0 < middle),
            MasterAt::Left | MasterAt::Middle => (Axis::Horizontal, area.width, false),
            MasterAt::Right => (Axis::Horizontal, area.width, true),
            MasterAt::Top => (Axis::Vertical, area.height, false),
            MasterAt::Bottom => (Axis::Vertical, area.height, true),
        };
        Some(MasterGrip {
            share: out.mfact,
            axis,
            length,
            reversed,
        })
    }

    fn is_on(&self, id: u64, output: &str) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|win| win.output == output)
    }

    /// The border between tile `id` and the one beside it in its row or column along `axis`.
    fn grip_pair(&self, id: u64, axis: Axis, edges: Edges) -> Option<PairGrip> {
        let own = self.windows.get(&id)?;
        // Start and length along the axis, and what tiles of one row or column have in common.
        let line = |rect: Rect| match axis {
            Axis::Horizontal => ((rect.x, rect.width), (rect.y, rect.height)),
            Axis::Vertical => ((rect.y, rect.height), (rect.x, rect.width)),
        };
        let ((start, length), common) = line(self.place_of(id)?);
        let beside: Vec<(i32, u32, u64)> = self
            .windows
            .values()
            .filter(|win| win.id != id && win.output == own.output && self.is_shown_tile(win.id))
            .filter_map(|win| Some((line(self.place_of(win.id)?), win.id)))
            .filter(|((_, theirs), _)| *theirs == common)
            .map(|(((start, length), _), other)| (start, length, other))
            .collect();
        let before = beside.iter().filter(|(at, ..)| *at < start).max();
        let after = beside.iter().filter(|(at, ..)| *at > start).min();
        let backwards = match axis {
            Axis::Horizontal => edges.left(),
            Axis::Vertical => edges.top(),
        };
        let (one, other) = if backwards {
            (before, after)
        } else {
            (after, before)
        };
        let &(at, theirs, neighbour) = one.or(other)?;
        let (first, second) = if at < start {
            (neighbour, id)
        } else {
            (id, neighbour)
        };
        let weight = |id: u64| self.windows.get(&id).map(|win| win.weight);
        Some(PairGrip {
            axis,
            first,
            second,
            weights: (weight(first)?, weight(second)?),
            length: length
                .saturating_add(theirs)
                .saturating_add(u32::from(self.config.tiling.inner_gap_px).saturating_mul(2)),
        })
    }

    /// Moves what `grip` holds to where the pointer is now. Neither side of a border gets less
    /// than a tenth of what the two have. `true` if that changed anything.
    pub fn pull_grip(&mut self, grip: &TileGrip, to: (f64, f64)) -> bool {
        let along = |axis| match axis {
            Axis::Horizontal => (grip.from.0, to.0),
            Axis::Vertical => (grip.from.1, to.1),
        };
        if grip.own != trellis_layout::Edges::default() {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "pixels on a screen; `as` saturates"
            )]
            let by = (
                (to.0 - grip.from.0).round() as i32,
                (to.1 - grip.from.1).round() as i32,
            );
            return self.pull_borders(grip.window, grip.own, by);
        }
        let mut changed = false;
        if let Some(pair) = grip.pair {
            let (from, to) = along(pair.axis);
            let both = pair.weights.0 + pair.weights.1;
            let share = split_ratio(pair.weights.0 / both, from, to, pair.length);
            let first = share.clamp(0.1, 0.9) * both;
            changed = self.set_weight(pair.first, first);
            changed |= self.set_weight(pair.second, both - first);
            if changed {
                self.relayout_all();
            }
        }
        if let Some(master) = grip.master {
            let (from, to) = along(master.axis);
            let (from, to) = if master.reversed {
                (to, from)
            } else {
                (from, to)
            };
            let share = split_ratio(master.share, from, to, master.length);
            changed |= self.set_master_share(grip.window, share);
        }
        changed
    }

    /// Moves a border of the focused tile a step the way `dir` points: the one to its right or
    /// below it, or the opposite one where there is none. A floating window gets larger (right,
    /// down) or smaller. `false` if there is no such border or it can go no further.
    pub(super) fn resize_focused(&mut self, dir: Direction) -> bool {
        let Some(id) = self.focused_window_id() else {
            return false;
        };
        let (axis, forward) = match dir {
            Direction::Left => (Axis::Horizontal, false),
            Direction::Right => (Axis::Horizontal, true),
            Direction::Up => (Axis::Vertical, false),
            Direction::Down => (Axis::Vertical, true),
        };
        let Some(area) = self.work_area_of(id) else {
            return false;
        };
        let length = match axis {
            Axis::Horizontal => area.width,
            Axis::Vertical => area.height,
        };
        let step = f64::from(length) * f64::from(KEY_STEP);
        let step = if forward { step } else { -step };
        if self.floats(id) {
            return self.resize_floating(id, axis, step);
        }
        let edge = match axis {
            Axis::Horizontal => Edges::RIGHT,
            Axis::Vertical => Edges::BOTTOM,
        };
        let from = self.windows.get(&id).map(|win| {
            let rect = win.geometry;
            let middle = |at: i32, length: u32| f64::from(length).mul_add(0.5, f64::from(at));
            (middle(rect.x, rect.width), middle(rect.y, rect.height))
        });
        let Some(mut grip) = from.and_then(|from| self.grip_tile(id, edge, from)) else {
            return false;
        };
        // Only a border that goes that way, and that of the tile before that of the master area.
        grip.pair = grip.pair.filter(|pair| pair.axis == axis);
        grip.master = grip.master.filter(|master| master.axis == axis);
        if grip.pair.is_some() {
            grip.master = None;
        }
        match axis {
            Axis::Horizontal => (grip.own.top, grip.own.bottom) = (false, false),
            Axis::Vertical => (grip.own.left, grip.own.right) = (false, false),
        }
        let to = match axis {
            Axis::Horizontal => (grip.from.0 + step, grip.from.1),
            Axis::Vertical => (grip.from.0, grip.from.1 + step),
        };
        self.pull_grip(&grip, to)
    }

    fn resize_floating(&mut self, id: u64, axis: Axis, by: f64) -> bool {
        let Some(win) = self.windows.get(&id).filter(|win| !win.is_fullscreen()) else {
            return false;
        };
        let (old, least) = (win.geometry, win.least);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to what a window can be"
        )]
        let grown = |length: u32, least: u32| {
            let least = least.max(LEAST_BY_KEYS).min(length);
            (f64::from(length) + by).clamp(f64::from(least), 16_384.0) as u32
        };
        let mut new = old;
        match axis {
            Axis::Horizontal => new.width = grown(old.width, least.0),
            Axis::Vertical => new.height = grown(old.height, least.1),
        }
        new != old && self.set_floating_geometry(id, new) != Some(old)
    }

    /// Gives all tiles on the focused window's screen an equal share. If they have one, the
    /// master area gets the size it has in the settings. `false` if both are so already.
    pub(super) fn even_out(&mut self) -> bool {
        let Some(id) = self.focused_window_id() else {
            return false;
        };
        let Some(output) = self.windows.get(&id).map(|win| win.output.clone()) else {
            return false;
        };
        if let Some(changed) = self.tell_layout(id, "even") {
            return changed;
        }
        let tiles: Vec<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|&tile| self.is_shown_tile(tile) && self.is_on(tile, &output))
            .collect();
        let mut changed = false;
        for tile in &tiles {
            changed |= self.set_weight(*tile, 1.0);
        }
        if changed {
            self.relayout_all();
            return true;
        }
        !tiles.is_empty() && self.set_master_share(id, self.config.tiling.mfact)
    }

    /// The share window `id` has of the row or column it is tiled in; `1.0` is an equal one.
    #[must_use]
    pub fn tile_share(&self, id: u64) -> f32 {
        self.windows.get(&id).map_or(1.0, |win| win.weight)
    }

    /// Sets [`Self::tile_share`], within a hundredth and ten times an equal one.
    pub fn set_tile_share(&mut self, id: u64, share: f32) {
        if self.set_weight(id, share.clamp(0.01, 10.0)) {
            self.relayout_all();
        }
    }

    /// Without arranging again. `true` if that changed it.
    fn set_weight(&mut self, id: u64, weight: f32) -> bool {
        let Some(win) = self.windows.get_mut(&id) else {
            return false;
        };
        if !weight.is_finite() || weight <= 0.0 || (win.weight - weight).abs() < f32::EPSILON {
            return false;
        }
        win.weight = weight;
        true
    }

    /// Sets the share of the master area on the output of window `id`, within the same limits
    /// as [`Self::adjust_mfact`]. `true` if that changed it.
    pub fn set_master_share(&mut self, id: u64, share: f32) -> bool {
        let Some(out) = self
            .windows
            .get(&id)
            .and_then(|win| self.outputs.get_mut(&win.output))
        else {
            return false;
        };
        let share = share.clamp(0.1, 0.9);
        if !share.is_finite() || (out.mfact - share).abs() < f32::EPSILON {
            return false;
        }
        out.mfact = share;
        out.save_current_tag_layout();
        self.relayout_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{LayoutId, ProtoError, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::tags::TagMask;
    use crate::workspace::NewWindowSpec;

    fn core_with(windows: usize) -> Result<(CompositorCore, Vec<u64>), ProtoError> {
        let mut config = TrellisConfig::default();
        config.rules.clear();
        let mut core = CompositorCore::new(config)?;
        core.connect_output(
            "one",
            Rect {
                x: 0,
                y: 0,
                width: 1000,
                height: 700,
            },
        );
        let ids = (0..windows)
            .map(|n| {
                core.map_window(NewWindowSpec {
                    app_id: format!("w{n}"),
                    title: String::new(),
                    initial_size: (400, 300),
                    kind: WindowKind::Normal,
                    parent_terminal_id: None,
                })
            })
            .collect();
        Ok((core, ids))
    }

    fn at(core: &CompositorCore, id: u64) -> Option<Rect> {
        core.window_placement(id).map(|p| p.geometry)
    }

    fn places(core: &CompositorCore, ids: &[u64]) -> Vec<Option<Rect>> {
        ids.iter().map(|&id| at(core, id)).collect()
    }

    fn pair(ids: &[u64]) -> Result<(u64, u64), ProtoError> {
        if let [a, b, ..] = *ids {
            return Ok((a, b));
        }
        Err(ProtoError::Validation {
            field: "test".to_owned(),
            reason: "two windows".to_owned(),
        })
    }

    #[test]
    fn swapping_exchanges_the_two_places_and_nothing_else() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(3)?;
        let (a, b) = pair(&ids)?;
        let (_, c) = pair(ids.get(1..).unwrap_or_default())?;
        let (ra, rb, rc) = (at(&core, a), at(&core, b), at(&core, c));
        assert!(core.swap_tiles(a, c));
        assert_eq!((at(&core, a), at(&core, b), at(&core, c)), (rc, rb, ra));
        assert!(!core.swap_tiles(a, a));
        assert!(!core.swap_tiles(a, 999));
        Ok(())
    }

    #[test]
    fn only_tiles_side_by_side_on_screen_swap() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let (a, b) = pair(&ids)?;
        core.set_layout(LayoutId::MONOCLE);
        assert!(!core.swap_tiles(a, b));
        assert_eq!(core.grip_tile(a, Edges::RIGHT, (0.0, 0.0)), None);
        core.set_layout(LayoutId::TILE);
        assert!(core.set_fullscreen(b, true));
        assert!(!core.swap_tiles(a, b));
        let _ = core.set_fullscreen(b, false);
        assert!(core.swap_tiles(a, b));
        core.focus_window(Some(b));
        core.send_focused_to_tags(TagMask::from_raw(2));
        assert!(!core.swap_tiles(a, b));
        let grip = core.grip_tile(a, Edges::RIGHT, (0.0, 0.0));
        assert_eq!(grip, None, "no stack area is left");
        Ok(())
    }

    #[test]
    fn the_master_share_is_set_within_its_limits() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let (a, _) = pair(&ids)?;
        let share = |core: &CompositorCore| core.outputs.get("one").map_or(0.0, |out| out.mfact);
        assert!(core.set_master_share(a, 0.7));
        assert!((share(&core) - 0.7).abs() < 1e-6);
        assert!(!core.set_master_share(a, 0.7), "nothing changed");
        assert!(core.set_master_share(a, 5.0));
        assert!((share(&core) - 0.9).abs() < 1e-6);
        assert!(core.set_master_share(a, -5.0));
        assert!((share(&core) - 0.1).abs() < 1e-6);
        assert!(!core.set_master_share(a, f32::NAN));
        assert!(!core.set_master_share(999, 0.5));
        Ok(())
    }

    /// Drags tile `id` at `edges` by `by`, and says by how much its size changed.
    fn pull(
        core: &mut CompositorCore,
        id: u64,
        edges: Edges,
        by: (i32, i32),
    ) -> Option<(i32, i32)> {
        let size = |core: &CompositorCore| {
            let rect = at(core, id)?;
            Some((rect.width.cast_signed(), rect.height.cast_signed()))
        };
        let before = size(core)?;
        let from = at(core, id).map(|r| (f64::from(r.x), f64::from(r.y)))?;
        let grip = core.grip_tile(id, edges, from)?;
        core.pull_grip(&grip, (from.0 + f64::from(by.0), from.1 + f64::from(by.1)));
        let after = size(core)?;
        Some((after.0 - before.0, after.1 - before.1))
    }

    #[test]
    fn the_arrows_move_the_border_the_way_they_point() -> Result<(), ProtoError> {
        use Direction::{Down, Left, Right, Up};
        let (mut core, ids) = core_with(4)?;
        let even = places(&core, &ids);
        let [master, top, middle, bottom] = ids[..] else {
            return pair(&[]).map(|_| ());
        };
        let press = |core: &mut CompositorCore, id: u64, dir| {
            core.focus_window(Some(id));
            let size = |core: &CompositorCore| {
                let rect = at(core, id).unwrap_or(Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                });
                (rect.width.cast_signed(), rect.height.cast_signed())
            };
            let before = size(core);
            let changed = core.resize_focused(dir);
            let after = size(core);
            (changed, after.0 - before.0, after.1 - before.1)
        };
        // 5 % of 1000 and of 700, give or take a pixel.
        let near = |got: (bool, i32, i32), want: (i32, i32)| {
            got.0 && (got.1 - want.0).abs() <= 2 && (got.2 - want.1).abs() <= 2
        };
        for (id, dir, want) in [
            (master, Right, (50, 0)),
            (master, Left, (-50, 0)),
            (bottom, Right, (-50, 0)),
            (bottom, Left, (50, 0)),
            (top, Down, (0, 35)),
            (top, Up, (0, -35)),
            (middle, Down, (0, 35)),
            (bottom, Down, (0, -35)),
            (bottom, Up, (0, 35)),
        ] {
            let got = press(&mut core, id, dir);
            assert!(near(got, want), "{id} {dir:?}: {got:?}");
        }
        assert_eq!(
            press(&mut core, master, Down),
            (false, 0, 0),
            "it has no neighbour there"
        );
        for _ in 0..40 {
            let _ = press(&mut core, top, Up);
        }
        assert!(!press(&mut core, top, Up).0, "there is an end to it");
        assert!(at(&core, top).is_some_and(|rect| rect.height > 0));

        // First the tiles of the stack, then the master area.
        let _ = press(&mut core, master, Right);
        assert!(core.even_out());
        assert_ne!(places(&core, &ids), even);
        assert!(core.even_out());
        assert_eq!(places(&core, &ids), even);
        assert!(!core.even_out());
        Ok(())
    }

    #[test]
    fn the_arrows_point_the_same_way_with_the_master_on_the_right() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let (master, other) = pair(&ids)?;
        let layout = core.layouts.registry.resolve("tile_left");
        core.set_layout(layout.unwrap_or(LayoutId::TILE));
        let border = |core: &CompositorCore| at(core, master).map(|rect| rect.x);
        let start = border(&core);
        assert!(start > at(&core, other).map(|rect| rect.x), "{layout:?}");
        for id in [master, other] {
            core.focus_window(Some(id));
            assert!(core.resize_focused(Direction::Right));
            assert!(border(&core) > start, "{id}");
            assert!(core.resize_focused(Direction::Left));
            assert_eq!(border(&core), start, "{id}");
        }
        Ok(())
    }

    #[test]
    fn a_window_that_cannot_fill_its_place_is_still_a_neighbour() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(4)?;
        let [_, top, middle, bottom] = ids[..] else {
            return pair(&[]).map(|_| ());
        };
        assert!(core.set_frame_limits(middle, (0, 0), (200, 100)));
        let small = at(&core, middle);
        assert_eq!(small.map(|r| (r.width, r.height)), Some((200, 100)));
        let grip = core.grip_tile(middle, Edges::BOTTOM, (0.0, 0.0));
        let held = grip.and_then(|grip| grip.pair).map(|p| (p.first, p.second));
        assert_eq!(held, Some((middle, bottom)));
        let grip = core.grip_tile(top, Edges::BOTTOM, (0.0, 0.0));
        let held = grip.and_then(|grip| grip.pair).map(|p| (p.first, p.second));
        assert_eq!(held, Some((top, middle)), "not the one behind it");
        Ok(())
    }

    #[test]
    fn the_arrows_resize_a_floating_window_but_not_below_its_least_size() -> Result<(), ProtoError>
    {
        let (mut core, ids) = core_with(2)?;
        let (a, b) = pair(&ids)?;
        let tile = at(&core, a);
        core.focus_window(Some(b));
        assert!(core.toggle_floating());
        let before = at(&core, b).map(|rect| (rect.x, rect.width));
        assert!(core.resize_focused(Direction::Right));
        let after = at(&core, b).map(|rect| (rect.x, rect.width));
        assert_eq!(after, before.map(|(x, width)| (x, width + 50)));
        for _ in 0..60 {
            let _ = core.resize_focused(Direction::Left);
        }
        assert_eq!(at(&core, b).map(|rect| rect.width), Some(LEAST_BY_KEYS));
        assert_ne!(at(&core, a), tile, "alone in the tiling");
        core.focus_window(None);
        assert!(!core.resize_focused(Direction::Right) && !core.even_out());
        Ok(())
    }

    fn close(got: Option<(i32, i32)>, want: (i32, i32)) -> bool {
        got.is_some_and(|got| (got.0 - want.0).abs() <= 1 && (got.1 - want.1).abs() <= 1)
    }

    #[test]
    fn every_border_between_tiles_follows_the_pointer() -> Result<(), ProtoError> {
        // Layout, tile, the edge it is taken at, the way of the pointer, what the tile gains.
        for (name, tile, edges, by, want) in [
            ("tile", 0, Edges::RIGHT, (60, 0), (60, 0)),
            ("tile", 2, Edges::BOTTOM, (0, 40), (0, 40)),
            ("tile", 2, Edges::TOP, (0, 40), (0, -40)),
            ("tile", 2, Edges::BOTTOM_LEFT, (-50, 40), (50, 40)),
            // Only up and down, though the hand is not steady.
            ("tile", 2, Edges::BOTTOM, (9, 40), (0, 40)),
            // Nothing below the last one: its upper border.
            ("tile", 3, Edges::BOTTOM, (0, -40), (0, 40)),
            // Nothing above the master: its one border.
            ("tile", 0, Edges::TOP, (60, 0), (60, 0)),
            ("tile_left", 0, Edges::LEFT, (-60, 0), (60, 0)),
            ("tile_bottom", 0, Edges::BOTTOM, (0, 40), (0, 40)),
            ("tile_bottom", 2, Edges::RIGHT, (40, 0), (40, 0)),
            ("tile_top", 0, Edges::TOP, (0, -40), (0, 40)),
            ("columns", 1, Edges::RIGHT, (40, 0), (40, 0)),
            ("rows", 1, Edges::BOTTOM, (0, 40), (0, 40)),
        ] {
            let (mut core, _) = core_with(4)?;
            let id = LayoutId::parse(name).map_err(|err| ProtoError::Validation {
                field: name.to_owned(),
                reason: err.to_string(),
            })?;
            core.set_layout(id);
            let order = core.window_order.clone();
            let window = order.get(tile).copied().unwrap_or_default();
            let got = pull(&mut core, window, edges, by);
            assert!(close(got, want), "{name} {tile} {edges:?}: {got:?}");
        }
        Ok(())
    }

    #[test]
    fn a_tile_keeps_a_tenth_and_a_swap_keeps_the_sizes() -> Result<(), ProtoError> {
        let (mut core, _) = core_with(3)?;
        let order = core.window_order.clone();
        let [_, upper, lower] = *order else {
            return Ok(());
        };
        let tall = |core: &CompositorCore, id| at(core, id).map_or(0, |rect| rect.height);
        let both = tall(&core, upper) + tall(&core, lower);
        pull(&mut core, upper, Edges::BOTTOM, (0, 5000));
        assert!(tall(&core, lower) >= both / 20, "{}", tall(&core, lower));
        assert!(tall(&core, upper) > 5 * tall(&core, lower));
        let (one, other) = (at(&core, upper), at(&core, lower));
        assert!(core.swap_tiles(upper, lower));
        assert_eq!((at(&core, upper), at(&core, lower)), (other, one));
        Ok(())
    }

    #[test]
    fn the_work_area_leaves_the_bar_out() -> Result<(), ProtoError> {
        let (core, ids) = core_with(1)?;
        let area = ids.first().and_then(|&id| core.work_area_of(id));
        assert_eq!(area.map(|a| (a.x, a.width)), Some((0, 1000)));
        assert!(area.is_some_and(|a| a.y > 0 && a.height < 700));
        assert_eq!(core.work_area_of(999), None);
        Ok(())
    }
}
