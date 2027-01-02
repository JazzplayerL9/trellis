//! Dragging tabs, and dropping a window on the tabs of a group.
//!
//! - A tab dragged along its strip changes places with the others. Dragged off it, its window
//!   leaves the group and goes on under the pointer like any dragged tile or floating window.
//! - A tile dragged with Super over a group changes nothing yet: the outline shows where it goes
//!   when the button is let go of. Over the tabs it becomes one of them, there; over the window
//!   the two tiles swap. (Other tiles swap at once. If a group did, it would be somewhere else
//!   before the pointer reaches its tabs.)
//! - A floating window is moved as always, and becomes a tab if it is let go of with the pointer
//!   on the tabs. The outline is above it there.
//! - A group dropped on the tabs of another brings all of its own.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), read 2026-12-31
//! **Hyprland** (`CHyprGroupBarDecoration::onBeginWindowDragOnDeco`, `onEndWindowDragOnDeco`;
//! BSD-3-Clause, behaviour only): a tab dragged off the bar leaves the group and goes on as a
//! moved window; a window dropped on the bar is put between the two tabs nearest to the pointer,
//! a floating one and a whole group too (`merge_floated_into_tiled_on_groupbar`,
//! `merge_groups_on_groupbar`, both on by default).
//! There both need the key for moving windows. **Web browsers** need none for a tab, and let it
//! change places on the strip; so here.

use trellis_proto::Rect;

use super::{HeadlessWaylandState, LEFT_BUTTON, LIFT_PX, What};
use crate::look::tabs;

/// What letting go of a lifted tile does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drop {
    /// It becomes tab number `slot` of the group of `member`.
    Tab { member: u64, slot: usize },
    /// It swaps with the tile of this group.
    Swap(u64),
    /// It lands here, as its layout says.
    Beside(Rect),
}

impl HeadlessWaylandState {
    /// The left button went down on `tab`, which is shown now.
    pub(in crate::wayland_headless) fn begin_tab_drag(&mut self, tab: u64) {
        if self.pointer.is_grabbed() || self.is_dragging() || self.draggable(tab).is_none() {
            return;
        }
        self.settle_resize();
        self.drag.swallowed.push(LEFT_BUTTON);
        let from = self.pointer_pos;
        self.begin_drag(tab, LEFT_BUTTON, What::Tab { from });
    }

    /// The pointer moved with a tab.
    pub(super) fn tab_step(&mut self, window: u64, from: (f64, f64)) {
        let (x, y) = self.pointer_pos;
        if (x - from.0).hypot(y - from.1) < LIFT_PX {
            return;
        }
        let Some(strip) = self.core.tab_strip_of(window) else {
            return;
        };
        let count = self.core.tabs_of(window).map_or(0, |(all, _)| all.len());
        if count < 2 {
            return;
        }
        if is_near(strip, (x, y)) {
            let right = f64::from(strip.width.saturating_sub(1));
            let along = (x - f64::from(strip.x)).clamp(0.0, right);
            if tabs::tab_at(strip.width, count, along)
                .is_some_and(|index| self.core.move_tab(window, index))
            {
                self.surface_dirty = true;
            }
            return;
        }
        if !self.core.lift_tab(window) {
            return;
        }
        let what = if self.core.floats(window) {
            self.put_under_pointer(window)
        } else {
            Some(What::Swap {
                from,
                lifted: true,
                landing: None,
            })
        };
        if let Some((what, active)) = what.zip(self.drag.active.as_mut()) {
            active.what = what;
        }
        self.after_core_change();
        self.redraw_hints.cursor = true;
    }

    /// Holds floating window `window` at the middle of its upper edge.
    fn put_under_pointer(&mut self, window: u64) -> Option<What> {
        let frame = self.draggable(window)?.rect;
        let half = i32::try_from(frame.width / 2).ok()?;
        #[allow(clippy::cast_possible_truncation, reason = "a place on the screen")]
        let (x, y) = (self.pointer_pos.0 as i32, self.pointer_pos.1 as i32);
        let held = Rect {
            x: x.saturating_sub(half),
            y: y.saturating_sub(HELD_AT),
            ..frame
        };
        self.place_dragged(window, held);
        self.draggable(window)
            .map(|frame| self.start_move(frame.rect))
    }

    /// Whether `other`, which the pointer is on, waits for the button to be let go of.
    pub(super) fn swaps_at_the_end(&self, other: u64) -> bool {
        self.core.tabs_of(other).is_some() || self.core.lands_on_release(other)
    }

    fn drop_of(&self, window: u64) -> Option<Drop> {
        let under = self.window_id_under_pointer();
        let on_tile = under.is_none_or(|id| self.core.tile_place(id).is_some());
        // Also between two tiles.
        let beside = || {
            let place = self.core.landing_at(window, self.pointer_pos);
            place.filter(|_| on_tile).map(|(own, _)| Drop::Beside(own))
        };
        let Some(other) = under.filter(|&id| id != window && self.swaps_at_the_end(id)) else {
            return beside();
        };
        let (px, py) = self.pointer_pos;
        let on_tabs = self
            .core
            .tab_strip_of(other)
            .is_some_and(|strip| crate::wayland_headless::contains(strip, px, py));
        if on_tabs {
            return self.drop_on(other);
        }
        if let Some(beside) = beside() {
            return Some(beside);
        }
        let both = self.core.tile_place(other).is_some() && self.core.tile_place(window).is_some();
        both.then_some(Drop::Swap(other))
    }

    /// A drop on the tabs of the group that `member` is shown for.
    fn drop_on(&self, member: u64) -> Option<Drop> {
        let strip = self.core.tab_strip_of(member)?;
        let count = self.core.tabs_of(member)?.0.len();
        let slot = tabs::slot_at(strip.width, count, self.pointer_pos.0 - f64::from(strip.x));
        Some(Drop::Tab { member, slot })
    }

    fn drop_of_floating(&self, window: u64) -> Option<Drop> {
        let member = self.core.tabs_beneath(window, self.pointer_pos)?;
        self.drop_on(member)
    }

    /// Where among the tabs below it the floating `window` goes.
    pub(super) fn landing_on_tabs(&self, window: u64) -> Option<Rect> {
        match self.drop_of_floating(window)? {
            Drop::Tab { member, slot } => self.place_among_tabs(window, member, slot),
            Drop::Swap(_) | Drop::Beside(_) => None,
        }
    }

    fn place_among_tabs(&self, window: u64, member: u64, slot: usize) -> Option<Rect> {
        let count = |id| self.core.tabs_of(id).map(|(all, _)| all.len());
        let strip = self.core.tab_strip_of(member)?;
        let coming = count(window).unwrap_or(1);
        let all = count(member)?.saturating_add(coming);
        let span = |index| tabs::tab_span(strip.width, tabs::BETWEEN, all, index);
        let (start, _) = span(slot);
        let (last, width) = span(slot.saturating_add(coming).saturating_sub(1));
        Some(Rect {
            x: strip.x.saturating_add(i32::try_from(start).ok()?),
            width: last.saturating_add(width).saturating_sub(start),
            ..strip
        })
    }

    /// Where lifted tile `window` goes if the button is let go of now.
    pub(super) fn landing_of(&self, window: u64) -> Option<Rect> {
        match self.drop_of(window) {
            Some(Drop::Tab { member, slot }) => self.place_among_tabs(window, member, slot),
            Some(Drop::Swap(other)) => self.core.tile_place(other),
            Some(Drop::Beside(place)) => Some(place),
            None => self.core.tile_place(window),
        }
    }

    /// The places other tiles get if lifted tile `window` is let go of now.
    pub(super) fn others_after(&self, window: u64) -> Vec<Rect> {
        match self.drop_of(window) {
            Some(Drop::Beside(_)) => self
                .core
                .landing_at(window, self.pointer_pos)
                .map_or_else(Vec::new, |(_, others)| others),
            _ => Vec::new(),
        }
    }

    /// The button is let go of: does what the outline showed.
    pub(super) fn drop_lifted(&mut self) {
        let Some(drag) = self.drag.active.filter(|&drag| self.drag_holds(drag)) else {
            return;
        };
        let drop = match drag.what {
            What::Swap { lifted: true, .. } => self.drop_of(drag.window),
            What::Move { lifted: true, .. } => self.drop_of_floating(drag.window),
            _ => return,
        };
        let changed = match drop {
            Some(Drop::Tab { member, slot }) => self.core.drop_on_tabs(drag.window, member, slot),
            Some(Drop::Swap(other)) => self.core.swap_tiles(drag.window, other),
            Some(Drop::Beside(_)) => self.core.land_at(drag.window, self.pointer_pos),
            None => false,
        };
        if changed {
            self.after_core_change();
        }
    }
}

/// How far below its upper edge a window taken off a strip is held.
const HELD_AT: i32 = 12;

/// Whether the pointer at `at` is on `strip` or so close that a hand may have slipped.
fn is_near(strip: Rect, at: (f64, f64)) -> bool {
    let beside = |at: f64, start: i32, length: u32| {
        let start = f64::from(start);
        at >= start - LIFT_PX && at < start + f64::from(length) + LIFT_PX
    };
    beside(at.0, strip.x, strip.width) && beside(at.1, strip.y, strip.height)
}
