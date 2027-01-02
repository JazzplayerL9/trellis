//! Groups: several windows in one tile, of which one is seen, like the tabs of a browser.
//!
//! # The tab that is shown stands for the group
//! To everything else a group is that one window: it has the place in the tiling order, the tags,
//! the size, and it is the one that floats or is fullscreen. Layouts, swapping, moving and
//! sending to a tag therefore know nothing of groups. The others wait behind it
//! (`ManagedWindow::behind_tab`) and count as not shown. When another tab is shown, it takes all
//! of that over ([`Place`]); before every arrangement the waiting ones get a copy, so that they
//! are on the tag of their group ([`CompositorCore::settle_groups`]).
//!
//! # Rules
//! - A new window opened from a group becomes a tab after the one shown and is shown
//!   (`tiling.group_new_windows`). Not one that floats, has a rule for its tag, belongs to a
//!   scene or comes back after a reload.
//! - When the shown tab closes or leaves, the one before it is shown, or else the one after it.
//! - A group with one window left is none any more. Only a new one, made with the key, may have
//!   one window: it waits for more.
//! - The tile is as large as the most demanding tab needs, and has a greatest size only if all
//!   have one, so that showing another tab never moves the neighbours.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-31
//! - **Hyprland** (`desktop/view/Group.cpp`, `layout/target/WindowGroupTarget.cpp`;
//!   BSD-3-Clause, behaviour only): a group is one entry of the layout, new windows join after
//!   the current one, fullscreen goes on to the tab that is shown, the tab before a closed one
//!   is next. Its groups of one stay groups, and the tile has the limits of the current tab.
//! - **sway** (`tree/arrange.c`; MIT, behaviour only): tabbed containers, whose children all
//!   have the same rectangle.

use trellis_proto::Rect;
use trellis_proto::window_place::TileSlot;

use super::{CompositorCore, ManagedWindow};
use crate::direction::{self, Direction};
use crate::look::tabs::{STRIP_GAP, STRIP_HEIGHT, strip_over};
use crate::tags::TagMask;

/// The windows of one tile.
#[derive(Debug, Clone)]
pub(super) struct Group {
    /// In the order of the tabs. Never empty.
    tabs: Vec<u64>,
    /// The one of [`Self::tabs`] that is seen.
    shown: u64,
    /// Its number in the checkpoint it came back from.
    restored: Option<u32>,
}

/// Which tab a window was before a reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedTab {
    /// The number of its group.
    pub group: u32,
    /// Its place among the tabs, from 0.
    pub index: u32,
    /// Whether it was the one that is seen.
    pub shown: bool,
}

/// What belongs to the tile and not to the window in it.
#[derive(Debug, Clone)]
struct Place {
    output: String,
    origin_output: String,
    tags: TagMask,
    floating: bool,
    floated_at: Option<Rect>,
    geometry: Rect,
    windowed: Option<Rect>,
    above_fullscreen: bool,
    weight: f32,
    slot: Option<TileSlot>,
    restore_slot: Option<usize>,
}

impl Place {
    fn of(win: &ManagedWindow) -> Self {
        Self {
            output: win.output.clone(),
            origin_output: win.origin_output.clone(),
            tags: win.tags,
            floating: win.floating,
            floated_at: win.free_place,
            geometry: win.geometry,
            windowed: win.windowed,
            above_fullscreen: win.above_fullscreen,
            weight: win.weight,
            slot: win.slot,
            restore_slot: win.restore_slot,
        }
    }

    /// The same for a window that is not seen, or stands beside the one that has the place.
    fn copy(self) -> Self {
        Self {
            geometry: self.windowed.unwrap_or(self.geometry),
            windowed: None,
            above_fullscreen: false,
            slot: None,
            restore_slot: None,
            ..self
        }
    }

    fn give(self, win: &mut ManagedWindow) {
        win.output = self.output;
        win.origin_output = self.origin_output;
        win.tags = self.tags;
        win.floating = self.floating;
        win.free_place = self.floated_at;
        win.geometry = self.geometry;
        win.windowed = self.windowed;
        win.above_fullscreen = self.above_fullscreen;
        win.weight = self.weight;
        win.slot = self.slot;
        win.restore_slot = self.restore_slot;
    }
}

/// Lets `one` and `other` change places in `order`.
fn trade(order: &mut [u64], one: u64, other: u64) {
    for id in order {
        if *id == one {
            *id = other;
        } else if *id == other {
            *id = one;
        }
    }
}

impl CompositorCore {
    fn group_index(&self, id: u64) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.tabs.contains(&id))
    }

    fn group_of(&self, id: u64) -> Option<&Group> {
        self.groups.iter().find(|group| group.tabs.contains(&id))
    }

    /// The windows of the group window `id` is in, in the order of their tabs, and the one that
    /// is shown. `None` if it is in no group.
    #[must_use]
    pub fn tabs_of(&self, id: u64) -> Option<(&[u64], u64)> {
        self.group_of(id)
            .map(|group| (group.tabs.as_slice(), group.shown))
    }

    /// Whether window `id` waits behind another tab of its group.
    #[must_use]
    pub fn is_behind_tab(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|win| win.behind_tab)
    }

    /// Which tab window `id` is, for a checkpoint.
    #[must_use]
    pub fn saved_tab(&self, id: u64) -> Option<SavedTab> {
        let group = self.group_index(id)?;
        let tabs = self.groups.get(group)?;
        let index = tabs.tabs.iter().position(|&tab| tab == id)?;
        Some(SavedTab {
            group: u32::try_from(group).ok()?,
            index: u32::try_from(index).ok()?,
            shown: tabs.shown == id,
        })
    }

    /// Makes the focused window a group that new windows join, or takes its group apart. The
    /// focus stays. `false` without a focused window, and for a scratchpad.
    pub fn toggle_group(&mut self) -> bool {
        let Some(id) = self.focused_window.filter(|&id| self.may_be_grouped(id)) else {
            return false;
        };
        if let Some(at) = self.group_index(id) {
            self.take_apart(at);
        } else {
            self.groups.push(Group {
                tabs: vec![id],
                shown: id,
                restored: None,
            });
        }
        self.relayout_all();
        true
    }

    pub(super) fn may_be_grouped(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|win| win.scratchpad.is_none() && win.swallowed_by.is_none())
    }

    /// Every tab of group `at` becomes a window of its own, in the order of the tabs.
    fn take_apart(&mut self, at: usize) {
        self.settle_groups();
        let group = self.groups.remove(at);
        let slot = self
            .window_order
            .iter()
            .take_while(|&&id| id != group.shown)
            .filter(|id| !group.tabs.contains(id))
            .count();
        self.window_order.retain(|id| !group.tabs.contains(id));
        let slot = slot.min(self.window_order.len());
        self.window_order
            .splice(slot..slot, group.tabs.iter().copied());
        for id in group.tabs {
            self.step_forward(id);
        }
    }

    /// Lets window `id`, which waited behind a tab, be seen as a window of its own.
    fn step_forward(&mut self, id: u64) {
        let Some(win) = self.windows.get_mut(&id).filter(|win| win.behind_tab) else {
            return;
        };
        win.behind_tab = false;
        if self.floats(id) {
            // Not exactly over the one it was behind.
            self.place_new_window(id);
        }
    }

    /// Shows tab `id` in the place of the one that is shown, with the focus if that one had it.
    /// The caller arranges again. `false` if it is shown already or no tab.
    pub(super) fn show_tab(&mut self, id: u64) -> bool {
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.tabs.contains(&id) && group.shown != id)
        else {
            return false;
        };
        let before = std::mem::replace(&mut group.shown, id);
        if let Some(old) = self.windows.get_mut(&before) {
            let place = Place::of(old);
            place.clone().copy().give(old);
            old.behind_tab = true;
            if let Some(new) = self.windows.get_mut(&id) {
                place.give(new);
                new.behind_tab = false;
            }
        }
        trade(&mut self.window_order, before, id);
        trade(&mut self.stacking, before, id);
        self.trade_in_memories(before, id);
        for out in self.outputs.values_mut() {
            for remembered in out.last_focused_by_tag.values_mut() {
                if *remembered == before {
                    *remembered = id;
                }
            }
        }
        if self.focused_window == Some(before) {
            self.focus_window(Some(id));
        }
        true
    }

    /// Shows the next (`forward`) or previous tab of the focused window's group, around the
    /// ends. `false` if there is no other.
    pub fn step_tab(&mut self, forward: bool) -> bool {
        let Some(id) = self.focused_window else {
            return false;
        };
        let Some((tabs, _)) = self.tabs_of(id) else {
            return false;
        };
        let next = |mut tabs: Box<dyn Iterator<Item = u64> + '_>| {
            tabs.by_ref().find(|&tab| tab == id);
            tabs.next()
        };
        let target = if forward {
            next(Box::new(tabs.iter().copied())).or_else(|| tabs.first().copied())
        } else {
            next(Box::new(tabs.iter().rev().copied())).or_else(|| tabs.last().copied())
        };
        let changed = target.is_some_and(|target| self.show_tab(target));
        if changed {
            self.relayout_all();
        }
        changed
    }

    /// The new window `id`, opened while `opener` had the focus, becomes a tab of the group of
    /// that window; see the module docs. `false`, changing nothing, if it does not belong there.
    pub fn join_opener(&mut self, id: u64, opener: Option<u64>) -> bool {
        let joins = self.config.tiling.group_new_windows
            && self.may_be_grouped(id)
            && self.group_index(id).is_none()
            // A side that was chosen for it says more.
            && self.layouts.beside != Some(id)
            && opener.is_some_and(|opener| {
                let (Some(new), Some(old)) = (self.windows.get(&id), self.windows.get(&opener))
                else {
                    return false;
                };
                opener != id
                    && !new.floating
                    && new.swallows_terminal.is_none()
                    && !old.behind_tab
                    && new.output == old.output
                    && new.tags == self.tags_viewed_on(&old.output)
                    && self.is_on_display(opener)
                    && self.group_index(opener).is_some()
            });
        let Some(opener) = opener.filter(|_| joins) else {
            return false;
        };
        self.join(id, opener);
        self.relayout_all();
        true
    }

    fn tags_viewed_on(&self, output: &str) -> TagMask {
        self.outputs
            .get(output)
            .map_or(TagMask::TAG_ONE, |out| out.selected_tags)
    }

    /// Makes `id` the tab after `anchor`, which is in a group or starts one, and shows it.
    pub(super) fn join(&mut self, id: u64, anchor: u64) {
        let _ = self.leave_group(id);
        let _ = self.show_tab(anchor);
        let at = self.group_index(anchor).unwrap_or_else(|| {
            self.groups.push(Group {
                tabs: vec![anchor],
                shown: anchor,
                restored: None,
            });
            self.groups.len().saturating_sub(1)
        });
        let Some(group) = self.groups.get_mut(at) else {
            return;
        };
        let after = group.tabs.iter().position(|&tab| tab == anchor);
        let slot = after.map_or(group.tabs.len(), |at| at.saturating_add(1));
        group.tabs.insert(slot, id);
        if let Some(win) = self.windows.get_mut(&id) {
            win.behind_tab = true;
        }
        let had_focus = self.focused_window == Some(id);
        let _ = self.show_tab(id);
        if had_focus {
            self.focus_window(Some(id));
        }
    }

    /// Takes window `id` out of its group without giving it a place. Another tab is shown if it
    /// was the shown one. Returns a window of the group that is left, if there was one.
    pub(super) fn leave_group(&mut self, id: u64) -> Option<u64> {
        let at = self.group_index(id)?;
        let group = self.groups.get(at)?;
        let place = group.tabs.iter().position(|&tab| tab == id)?;
        let next = place
            .checked_sub(1)
            .or(Some(1))
            .and_then(|near| group.tabs.get(near).copied());
        let left = if group.shown == id {
            next.inspect(|&next| {
                let _ = self.show_tab(next);
            })
        } else {
            Some(group.shown)
        };
        // `wl-copy` and the like open a window that is gone before it draws: nothing happened,
        // and a group that waits for its second window goes on waiting.
        let was_seen = self.windows.get(&id).is_none_or(|win| win.has_drawn);
        if let Some(group) = self.groups.get_mut(at) {
            group.tabs.retain(|&tab| tab != id);
            if group.tabs.is_empty() || (group.tabs.len() < 2 && was_seen) {
                self.groups.remove(at);
            }
        }
        if let Some(win) = self.windows.get_mut(&id) {
            win.behind_tab = false;
        }
        left
    }

    /// Takes tab `id` out of its group and puts it beside it: after it, or before. `false` if it
    /// is in none or alone there.
    pub(super) fn take_out(&mut self, id: u64, after: bool) -> bool {
        if self.tabs_of(id).is_none_or(|(tabs, _)| tabs.len() < 2) {
            return false;
        }
        let had_focus = self.focused_window == Some(id);
        let Some(left) = self.leave_group(id) else {
            return false;
        };
        let place = self.windows.get(&left).map(|win| Place::of(win).copy());
        if let Some((place, win)) = place.zip(self.windows.get_mut(&id)) {
            place.give(win);
            win.weight = 1.0;
        }
        self.window_order.retain(|&other| other != id);
        let beside = self.window_order.iter().position(|&other| other == left);
        let slot = beside.map_or(self.window_order.len(), |at| {
            at.saturating_add(usize::from(after))
        });
        self.window_order.insert(slot, id);
        if self.floats(id) {
            self.place_new_window(id);
        }
        if had_focus {
            self.focus_window(Some(id));
        }
        true
    }

    /// Makes window `id` tab number `index` of its group, from 0. `false` if it is that already,
    /// or in none.
    pub fn move_tab(&mut self, id: u64, index: usize) -> bool {
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.tabs.contains(&id))
        else {
            return false;
        };
        let index = index.min(group.tabs.len().saturating_sub(1));
        if group.tabs.get(index) == Some(&id) {
            return false;
        }
        group.tabs.retain(|&tab| tab != id);
        group.tabs.insert(index, id);
        true
    }

    /// Takes tab `id` out of its group; it comes after it. `false` if it is alone there.
    pub fn lift_tab(&mut self, id: u64) -> bool {
        let lifted = self.take_out(id, true);
        if lifted {
            self.relayout_all();
        }
        lifted
    }

    /// Window `id`, with all the tabs of its group if it is in one, comes before tab number
    /// `slot` of the group of `member`, and is shown. `false`, changing nothing, if that cannot
    /// be.
    pub fn drop_on_tabs(&mut self, id: u64, member: u64, slot: usize) -> bool {
        let Some(target) = self.group_index(member) else {
            return false;
        };
        let own = self.group_index(id);
        if own == Some(target) || !self.may_be_grouped(id) {
            return false;
        }
        // The others are behind `id` already, and stay hidden while they change groups.
        let moving = own.map_or_else(|| vec![id], |own| self.groups.remove(own).tabs);
        self.join(id, member);
        if let Some(group) = self.groups.iter_mut().find(|g| g.tabs.contains(&id)) {
            group.tabs.retain(|tab| *tab != id);
            let slot = slot.min(group.tabs.len());
            group.tabs.splice(slot..slot, moving);
        }
        self.relayout_all();
        true
    }

    /// The shown window of the group whose tabs are at `at`, below the dragged window `id`.
    /// `None` if another window lies between, or `id` cannot become a tab.
    #[must_use]
    pub fn tabs_beneath(&self, id: u64, at: (f64, f64)) -> Option<u64> {
        let within = |rect: Rect| crate::wayland_headless::contains(rect, at.0, at.1);
        let seen = || {
            let others = self.windows.values().filter(|win| win.id != id);
            others.filter(|win| self.is_on_display(win.id))
        };
        if !self.may_be_grouped(id) || seen().any(ManagedWindow::is_fullscreen) {
            return None;
        }
        seen()
            .filter(|win| within(win.geometry) || self.tab_strip_of(win.id).is_some_and(within))
            .max_by_key(|win| (self.floats(win.id), self.stack_position(win.id)))
            .filter(|win| self.tab_strip_of(win.id).is_some_and(within))
            .map(|win| win.id)
    }

    /// The nearest place to `frame`, where window `id` floats, that leaves its tabs in the area
    /// free for windows.
    pub(super) fn below_its_tabs(&self, id: u64, frame: Rect) -> Rect {
        let top = self
            .tabs_of(id)
            .and_then(|_| self.work_area_of(id))
            .and_then(|area| area.y.checked_add_unsigned(STRIP_HEIGHT + STRIP_GAP));
        Rect {
            y: top.map_or(frame.y, |top| frame.y.max(top)),
            ..frame
        }
    }

    /// Moves the floating groups down whose tabs are not in reach.
    fn uncover_tabs(&mut self) {
        let shown: Vec<u64> = self.groups.iter().map(|group| group.shown).collect();
        for id in shown {
            if !self.floats(id) || self.is_fullscreen(id) {
                continue;
            }
            let Some(now) = self.windows.get(&id).map(|win| win.geometry) else {
                continue;
            };
            let place = self.below_its_tabs(id, now);
            if let Some(win) = self.windows.get_mut(&id).filter(|_| place != now) {
                win.set_windowed_geometry(place);
            }
        }
    }

    /// [`Self::take_out`] for a dialog that joined a group by mistake: a group that waits for
    /// its second window goes on waiting.
    pub(super) fn take_out_dialog(&mut self, id: u64) {
        let other = self
            .tabs_of(id)
            .and_then(|(tabs, _)| tabs.iter().copied().find(|&tab| tab != id));
        if self.take_out(id, true)
            && let Some(other) = other
            && self.group_index(other).is_none()
        {
            self.groups.push(Group {
                tabs: vec![other],
                shown: other,
                restored: None,
            });
        }
    }

    /// The focused window leaves its group on side `dir`, or if it is in none, goes into the
    /// tile on that side, which becomes a group if it is not one. `false`, changing nothing, if
    /// there is no tile.
    pub fn group_in_direction(&mut self, dir: Direction) -> bool {
        let Some((_, windows, origin)) = self.focused_candidate() else {
            return false;
        };
        let id = origin.id;
        if !self.take_out(id, dir.is_forward()) {
            let there = direction::tile_in_direction(&origin, &windows, dir, self.tile_gap())
                .filter(|_| !origin.floating && !self.is_fullscreen(id))
                .filter(|&there| self.may_be_grouped(id) && self.may_be_grouped(there));
            let Some(there) = there else {
                return false;
            };
            self.join(id, there);
        }
        self.relayout_all();
        true
    }

    /// Window `id` of a scene goes into one tile with those of `others` that are tiled on its
    /// tags. Each has its place among the tabs, and `id` has `index`. It is seen if `shown`,
    /// and else stays behind the one that is. Nothing happens if none of the others is there: a
    /// group begins with its second window.
    pub fn gather_tab(&mut self, id: u64, index: usize, shown: bool, others: &[(u64, usize)]) {
        let Some(win) = self.windows.get(&id) else {
            return;
        };
        let (output, tags) = (win.output.clone(), win.tags);
        let tiled = |core: &Self, id: u64| {
            core.may_be_grouped(id)
                && core
                    .windows
                    .get(&id)
                    .is_some_and(|win| !win.floating && win.output == output && win.tags == tags)
        };
        let there: Vec<(u64, usize)> = others
            .iter()
            .copied()
            .filter(|&(other, _)| other != id && tiled(self, other))
            .collect();
        // One in a group rather than one that was taken out of it.
        let grouped = there
            .iter()
            .find(|(other, _)| self.group_index(*other).is_some());
        let Some(&(anchor, _)) = grouped.or_else(|| there.first()) else {
            return;
        };
        if !tiled(self, id) {
            return;
        }
        let had_focus = self.focused_window == Some(id);
        let own = self.group_index(id);
        if own.is_some() && own != self.group_index(anchor) {
            let _ = self.take_out(id, true);
            let _ = self.leave_group(id);
        }
        let at = self.group_index(anchor).unwrap_or_else(|| {
            self.groups.push(Group {
                tabs: vec![anchor],
                shown: anchor,
                restored: None,
            });
            self.groups.len().saturating_sub(1)
        });
        let Some(group) = self.groups.get_mut(at) else {
            return;
        };
        if !group.tabs.contains(&id) {
            let place_of = |tab: &u64| there.iter().find(|(other, _)| other == tab).map(|o| o.1);
            // Tabs that are not of the scene stay beside the one they were opened from.
            let before = group
                .tabs
                .iter()
                .position(|tab| place_of(tab).is_some_and(|other| other > index));
            let slot = before.unwrap_or(group.tabs.len());
            group.tabs.insert(slot, id);
            if let Some(win) = self.windows.get_mut(&id) {
                win.behind_tab = true;
            }
        }
        if shown {
            let _ = self.show_tab(id);
        }
        if had_focus {
            self.focus_window(self.group_of(id).map(|group| group.shown));
        }
        self.relayout_all();
    }

    /// Window `id` came back after a reload and was `tab`.
    pub fn rejoin_group(&mut self, id: u64, tab: SavedTab) {
        if self.group_index(id).is_some() {
            return;
        }
        if let Some(win) = self.windows.get_mut(&id) {
            win.restore_tab = Some(tab.index);
        }
        let windows = &self.windows;
        let index = |id: &u64| windows.get(id).and_then(|win| win.restore_tab);
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.restored == Some(tab.group))
        else {
            self.groups.push(Group {
                tabs: vec![id],
                shown: id,
                restored: Some(tab.group),
            });
            return;
        };
        let slot = group
            .tabs
            .iter()
            .position(|other| index(other).is_none_or(|other| other > tab.index))
            .unwrap_or(group.tabs.len());
        group.tabs.insert(slot, id);
        let before = group.shown;
        let had_focus = self.focused_window == Some(id);
        let place = self.windows.get(&id).map(Place::of);
        if let Some(win) = self.windows.get_mut(&id) {
            win.behind_tab = true;
        }
        if tab.shown {
            // It knows the place of the group; the one that stood in for it does not.
            if let Some((place, old)) = place.zip(self.windows.get_mut(&before)) {
                place.give(old);
            }
            let _ = self.show_tab(id);
            self.sort_by_restore_slot();
        }
        if had_focus {
            self.focus_window(self.group_of(id).map(|group| group.shown));
        }
        self.relayout_all();
    }

    /// `new` takes the tab of `old`, which it hides or uncovers, where the group is by now.
    pub(super) fn replace_tab(&mut self, old: u64, new: u64) {
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.tabs.contains(&old))
        else {
            return;
        };
        for tab in &mut group.tabs {
            if *tab == old {
                *tab = new;
            }
        }
        if group.shown == old {
            group.shown = new;
        }
        let was = self
            .windows
            .get(&old)
            .map(|win| (Place::of(win), win.behind_tab));
        if let Some(((place, behind), win)) = was.zip(self.windows.get_mut(&new)) {
            place.give(win);
            win.behind_tab = behind;
        }
    }

    /// The windows behind a tab are where their group is.
    pub(super) fn settle_groups(&mut self) {
        self.uncover_tabs();
        for group in &self.groups {
            let Some(place) = self
                .windows
                .get(&group.shown)
                .map(|win| Place::of(win).copy())
            else {
                continue;
            };
            for tab in group.tabs.iter().filter(|&&tab| tab != group.shown) {
                if let Some(win) = self.windows.get_mut(tab) {
                    place.clone().give(win);
                }
            }
        }
    }

    /// The least and the greatest size of the frame of tile `id`, with all its tabs in mind.
    pub(super) fn tile_limits(&self, id: u64) -> ((u32, u32), (u32, u32)) {
        let own = [id];
        let tabs = self.tabs_of(id).map_or(own.as_slice(), |(tabs, _)| tabs);
        let most = |one: u32, other: u32| {
            if one == 0 || other == 0 {
                0
            } else {
                one.max(other)
            }
        };
        tabs.iter()
            .filter_map(|tab| self.windows.get(tab))
            .map(|win| (win.least, win.most))
            .reduce(|(least, greatest), (l, g)| {
                (
                    (least.0.max(l.0), least.1.max(l.1)),
                    (most(greatest.0, g.0), most(greatest.1, g.1)),
                )
            })
            .map(|(least, greatest)| {
                // The strip needs its room, too.
                let strip = if self.tabs_of(id).is_some() {
                    STRIP_HEIGHT + STRIP_GAP
                } else {
                    0
                };
                let high = |side: u32| {
                    if side == 0 {
                        0
                    } else {
                        side.saturating_add(strip)
                    }
                };
                ((least.0, high(least.1)), (greatest.0, high(greatest.1)))
            })
            .unwrap_or_default()
    }

    /// Whether there is any group.
    #[must_use]
    pub const fn has_groups(&self) -> bool {
        !self.groups.is_empty()
    }

    /// Every tab of every group, and whether it waits behind another.
    pub fn all_tabs(&self) -> impl Iterator<Item = (u64, bool)> {
        self.groups.iter().flat_map(|group| {
            let tabs = group.tabs.iter();
            tabs.map(|&tab| (tab, tab != group.shown))
        })
    }

    /// The groups on screen: their tabs in order, and the one that is shown.
    pub fn groups_on_display(&self) -> impl Iterator<Item = (&[u64], u64)> {
        self.groups
            .iter()
            .filter(|group| self.is_on_display(group.shown))
            .map(|group| (group.tabs.as_slice(), group.shown))
    }

    /// Where the tabs of the group are that window `id` is shown for. `None` for any other
    /// window, a fullscreen one, and a tile too low for them.
    #[must_use]
    pub fn tab_strip_of(&self, id: u64) -> Option<Rect> {
        let group = self.group_of(id).filter(|group| group.shown == id)?;
        let strip = strip_over(self.windows.get(&group.shown)?.geometry);
        let fits = self.floats(id) || self.place_of(id).is_some_and(|tile| strip.y >= tile.y);
        (fits && !self.is_fullscreen(id)).then_some(strip)
    }

    /// Shows the tab after `shown`, or before it, stopping at the ends.
    pub fn step_tab_of(&mut self, shown: u64, forward: bool) -> bool {
        let Some((tabs, _)) = self.tabs_of(shown) else {
            return false;
        };
        let at = tabs.iter().position(|&tab| tab == shown);
        let next = at.and_then(|at| {
            if forward {
                at.checked_add(1)
            } else {
                at.checked_sub(1)
            }
        });
        let target = next.and_then(|next| tabs.get(next).copied());
        let changed = target.is_some_and(|target| self.show_tab(target));
        if changed {
            self.relayout_all();
        }
        changed
    }
}

#[cfg(test)]
mod tests;
