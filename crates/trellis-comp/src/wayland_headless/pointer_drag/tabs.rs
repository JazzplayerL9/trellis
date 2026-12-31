//! Dragging tabs, and dropping a tile on the tabs of a group.
//!
//! - A tab dragged along its strip changes places with the others. Dragged off it, its window
//!   leaves the group and goes on under the pointer like any dragged tile or floating window.
//! - A tile dragged with Super over a group changes nothing yet: the outline shows where it goes
//!   when the button is let go of. Over the tabs it becomes one of them, there; over the window
//!   the two tiles swap. (Other tiles swap at once. If a group did, it would be somewhere else
//!   before the pointer reaches its tabs.)
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), read 2026-12-31
//! **Hyprland** (`CHyprGroupBarDecoration::onBeginWindowDragOnDeco`, `onEndWindowDragOnDeco`;
//! BSD-3-Clause, behaviour only): a tab dragged off the bar leaves the group and goes on as a
//! moved window; a window dropped on the bar is put between the two tabs nearest to the pointer.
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
        self.core.tabs_of(other).is_some()
    }

    fn drop_of(&self, window: u64) -> Option<Drop> {
        let other = self
            .window_id_under_pointer()
            .filter(|&other| other != window && self.swaps_at_the_end(other))?;
        let (px, py) = self.pointer_pos;
        let strip = self
            .core
            .tab_strip_of(other)
            .filter(|&strip| crate::wayland_headless::contains(strip, px, py));
        // A group has no place among the tabs of another one.
        if let Some(strip) = strip
            && self.core.tabs_of(window).is_none()
        {
            let count = self.core.tabs_of(other)?.0.len();
            let slot = tabs::slot_at(strip.width, count, px - f64::from(strip.x));
            return Some(Drop::Tab {
                member: other,
                slot,
            });
        }
        let both = self.core.tile_place(other).is_some() && self.core.tile_place(window).is_some();
        both.then_some(Drop::Swap(other))
    }

    /// Where lifted tile `window` goes if the button is let go of now.
    pub(super) fn landing_of(&self, window: u64) -> Option<Rect> {
        match self.drop_of(window) {
            Some(Drop::Tab { member, slot }) => {
                let strip = self.core.tab_strip_of(member)?;
                let count = self.core.tabs_of(member)?.0.len();
                let (start, width) =
                    tabs::tab_span(strip.width, tabs::BETWEEN, count.saturating_add(1), slot);
                Some(Rect {
                    x: strip.x.saturating_add(i32::try_from(start).ok()?),
                    width,
                    ..strip
                })
            }
            Some(Drop::Swap(other)) => self.core.tile_place(other),
            None => self.core.tile_place(window),
        }
    }

    /// The button is let go of: does what the outline showed.
    pub(super) fn drop_lifted(&mut self) {
        let Some(drag) = self.drag.active.filter(|&drag| self.drag_holds(drag)) else {
            return;
        };
        if !matches!(drag.what, What::Swap { lifted: true, .. }) {
            return;
        }
        let changed = match self.drop_of(drag.window) {
            Some(Drop::Tab { member, slot }) => self.core.drop_on_tabs(drag.window, member, slot),
            Some(Drop::Swap(other)) => self.core.swap_tiles(drag.window, other),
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
