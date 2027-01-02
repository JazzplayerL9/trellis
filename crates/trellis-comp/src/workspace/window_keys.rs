//! What the window keys ([`crate::window_keys`]) do to the windows.
//!
//! The geometry is [`crate::direction`] and the order behind `Super+Tab` is
//! [`crate::hold_cycle`]; this part gives them the windows as they are laid out, and applies
//! the answer. It works from the rectangles the layout produced, never from the kind of
//! layout, so it holds for any layout.
//!
//! # What each key does
//! - **Focus in a direction.** On the focused output, by the rules of [`crate::direction`]. A
//!   fullscreen window counts at the place it goes back to, so the keys work as if it were not
//!   fullscreen (and focusing a tile ends fullscreen, as every focus change does; see
//!   `fullscreen`). With nothing on that side the focus goes to the output there: to the window
//!   last used on it, or to the empty output, where the next window then opens. With no output
//!   there either, tiles lying on one place (one window at a time) wrap around.
//! - **Swap in a direction.** With the tile on that side, by `swap_tiles`. With no tile there
//!   the window goes to the output on that side. A floating window has no place to swap; it
//!   only goes to the output.
//! - **Swap with the next or previous tile**, around the ends; the focus stays on the window.
//! - **Make it the master.** The focused tile becomes the first; the others keep their order.
//!   On the first one, the second comes up and gets the focus, so the key goes back and forth
//!   between the two.
//! - **Send to the next output**, in the order of their names, around the last. It takes the
//!   tags viewed there, keeps the focus, and that output is its home from then on. A floating
//!   window keeps its place relative to the output's corner.
//! - **Switch** (`Super+Tab`): [`CompositorCore::switch_window`].
//! - **Last tags**: the tags viewed before on the focused output; again goes back.
//! - **Urgent**: the first window in tiling order that asks for attention; its tag is viewed if
//!   it is not shown.
//!
//! # Where a new window goes
//! [`CompositorCore::place_in_tiling_order`] reads `tiling.new_window`. Only a window that is
//! tiled when it opens is placed by it: dialogs, rule-floated windows and scratchpads, and an
//! app that takes its terminal's place, go to the end as before. Windows put back after a
//! reload are sorted by their saved slots afterwards, whatever this says.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **Hyprland** (`layout/algorithm/tiled/master/MasterAlgorithm.cpp` `moveTargetInDirection`,
//!   `swapwithmaster`, `addTarget`; BSD-3-Clause): swapping with the window on that side and
//!   going to the monitor there when there is none (`binds:window_direction_monitor_fallback`);
//!   the first child coming up when the master is asked to become master; `new_status`,
//!   `new_on_top` and `new_on_active` for new windows.
//! - **Awesome** (`awesomerc.lua`, `lib/awful/client.lua` `swap.byidx`, `move_to_screen`,
//!   `lib/awful/client/urgent.lua` `jumpto`; GPL, behavior only): swapping around the ends; the next screen, cycling, with the focus
//!   following the window onto the tag selected there; jumping to the urgent client and
//!   viewing its tag; the tags viewed before.
//! - **`dwl`/`dwm`** (`zoom`; behavior as their manuals describe it, not re-read): the window
//!   moves to the front and the others keep their order, instead of trading places with the
//!   master as Awesome and Hyprland do, which sends the old master to the far end.
//! - **sway** (`sway/commands/focus.c`; MIT): focusing a window behind a fullscreen one by key
//!   is allowed and ends fullscreen; wrapping in a stack of tabs.

use std::collections::BTreeMap;

use trellis_proto::Rect;
use trellis_proto::config::NewWindowPlacement;

use super::CompositorCore;
use crate::actions::ActionOutcome;
use crate::direction::{self, Candidate, Direction};
use crate::hold_cycle::{HoldCycle, settled_history};
use crate::tags::TagMask;
use crate::window_keys::WindowAction;

/// The tags an output shows and the ones it showed before.
#[derive(Debug, Clone, Copy)]
struct ViewHistory {
    current: TagMask,
    previous: Option<TagMask>,
}

/// A `Super+Tab` cycle in progress, and what to put back when it is over.
#[derive(Debug, Clone)]
struct Switching {
    cycle: HoldCycle,
    /// The focus history from before the first tap.
    history: Vec<u64>,
    /// Per output, the window remembered for each tag view before the first tap.
    remembered: BTreeMap<String, BTreeMap<u16, u64>>,
}

/// What the window keys remember between presses.
#[derive(Debug, Clone, Default)]
pub(super) struct KeyMemory {
    views: BTreeMap<String, ViewHistory>,
    switching: Option<Switching>,
}

impl CompositorCore {
    /// How recently window `id` had the focus: higher is more recent, `0` is never.
    fn recency(&self, id: u64) -> usize {
        self.focus_history
            .iter()
            .position(|&other| other == id)
            .map_or(0, |at| at.saturating_add(1))
    }

    /// The windows shown on `output`, in tiling order, as [`crate::direction`] sees them.
    fn candidates_on(&self, output: &str) -> Vec<Candidate> {
        self.window_order
            .iter()
            .filter(|&&id| self.is_window_visible_on(id, output))
            .filter_map(|id| self.windows.get(id))
            .map(|win| Candidate {
                id: win.id,
                rect: win.windowed_geometry(),
                floating: self.is_floating(win),
                recency: self.recency(win.id),
            })
            .collect()
    }

    /// The widest space the layout leaves between two neighbouring tiles, with room for
    /// rounding.
    pub(super) fn tile_gap(&self) -> u32 {
        u32::from(self.config.tiling.inner_gap_px).saturating_add(2)
    }

    /// The output the focused window is shown on, with the window as a candidate.
    pub(super) fn focused_candidate(&self) -> Option<(String, Vec<Candidate>, Candidate)> {
        let id = self.focused_window?;
        let output = self.windows.get(&id)?.output.clone();
        let windows = self.candidates_on(&output);
        let origin = windows.iter().find(|w| w.id == id).copied()?;
        Some((output, windows, origin))
    }

    /// The name of the output on side `dir` of `output`.
    fn output_on_side(&self, output: &str, dir: Direction) -> Option<String> {
        let from = self.outputs.get(output)?.geometry;
        let others: Vec<(&String, Rect)> = self
            .outputs
            .iter()
            .filter(|(name, _)| name.as_str() != output)
            .map(|(name, out)| (name, out.geometry))
            .collect();
        let rects: Vec<Rect> = others.iter().map(|(_, rect)| *rect).collect();
        let index = direction::output_in_direction(from, &rects, dir)?;
        others.get(index).map(|(name, _)| (*name).clone())
    }

    /// Gives window `id` the focus as a key does: it is raised too.
    fn focus_by_key(&mut self, id: u64) {
        self.focus_window(Some(id));
        let _ = self.raise_window(id);
    }

    /// Focuses `output`: the window last used on what it shows, or nothing if it is empty. New
    /// windows open there from now on.
    fn focus_output(&mut self, output: &str) {
        if !self.outputs.contains_key(output) {
            return;
        }
        let next = self.preferred_visible_window_on(output);
        self.focused_output = Some(output.to_owned());
        match next {
            Some(id) => self.focus_by_key(id),
            None => self.focus_window(None),
        }
    }

    /// Moves the focus to the window on side `dir`, or to the output there; see the module
    /// docs. `false`, changing nothing, if there is neither.
    pub fn focus_in_direction(&mut self, dir: Direction) -> bool {
        let Some(output) = self.focused_output.clone() else {
            return false;
        };
        let windows = self.candidates_on(&output);
        let origin = self
            .focused_window
            .and_then(|id| windows.iter().find(|w| w.id == id).copied());
        let gap = self.tile_gap();
        let target = origin.map_or_else(
            // Nothing has the focus here: any arrow takes the window last used.
            || self.preferred_visible_window_on(&output),
            |origin| direction::window_in_direction(&origin, &windows, dir, gap),
        );
        if let Some(target) = target {
            self.focus_by_key(target);
            return true;
        }
        if let Some(next) = self.output_on_side(&output, dir) {
            self.focus_output(&next);
            return true;
        }
        let around =
            origin.and_then(|o| direction::stack_step(&o, &windows, dir.is_forward(), true));
        around.is_some_and(|target| {
            self.focus_by_key(target);
            true
        })
    }

    /// Swaps the focused tile with the tile on side `dir`, or sends the focused window to the
    /// output there. `false`, changing nothing, if there is neither or the layout has no
    /// places to swap.
    pub fn swap_in_direction(&mut self, dir: Direction) -> bool {
        let Some((output, windows, origin)) = self.focused_candidate() else {
            return false;
        };
        let told = match dir {
            Direction::Left => "move left",
            Direction::Right => "move right",
            Direction::Up => "move up",
            Direction::Down => "move down",
        };
        // A layout may have an empty place on that side.
        if !origin.floating && self.tell_layout(origin.id, told) == Some(true) {
            return true;
        }
        if !origin.floating
            && let Some(target) =
                direction::tile_in_direction(&origin, &windows, dir, self.tile_gap())
        {
            return self.swap_tiles(origin.id, target);
        }
        self.output_on_side(&output, dir)
            .is_some_and(|next| self.send_window_to_output(origin.id, &next))
    }

    /// Swaps the focused tile with the next (`forward`) or previous tile in tiling order,
    /// around the ends. `false`, changing nothing, without another tile.
    pub fn swap_with_neighbour(&mut self, forward: bool) -> bool {
        let Some((_, windows, origin)) = self.focused_candidate() else {
            return false;
        };
        let tiles: Vec<u64> = windows
            .iter()
            .filter(|w| !w.floating)
            .map(|w| w.id)
            .collect();
        let Some(at) = tiles.iter().position(|&id| id == origin.id) else {
            return false;
        };
        let last = tiles.len().saturating_sub(1);
        let other = match (forward, at) {
            (true, at) if at < last => at.saturating_add(1),
            (true, _) => 0,
            (false, 0) => last,
            (false, at) => at.saturating_sub(1),
        };
        tiles
            .get(other)
            .is_some_and(|&other| self.swap_tiles(origin.id, other))
    }

    /// Makes the focused tile the first one; if it is, the second one, which then has the
    /// focus. `false`, changing nothing, if the focused window is no tile or the only one.
    pub fn promote_focused(&mut self) -> bool {
        let Some((_, windows, origin)) = self.focused_candidate() else {
            return false;
        };
        let tiles: Vec<u64> = windows
            .iter()
            .filter(|w| !w.floating)
            .map(|w| w.id)
            .collect();
        let (Some(&first), Some(at)) =
            (tiles.first(), tiles.iter().position(|&id| id == origin.id))
        else {
            return false;
        };
        let rising = if at == 0 {
            tiles.get(1).copied()
        } else {
            Some(origin.id)
        };
        let Some(rising) = rising else {
            return false;
        };
        if self.layout_remembers(rising) {
            // Put in front, it would move every window on by a place; so the two trade.
            let traded = self.swap_tiles(rising, first);
            self.focus_by_key(rising);
            return traded;
        }
        self.window_order.retain(|&id| id != rising);
        let slot = self
            .window_order
            .iter()
            .position(|&id| id == first)
            .unwrap_or(0);
        self.window_order.insert(slot, rising);
        self.focus_by_key(rising);
        self.relayout_all();
        true
    }

    /// Sends the focused window to the next output, in the order of the outputs' names and
    /// around the last one. `false`, changing nothing, with one output or no focused window.
    pub fn send_focused_to_next_output(&mut self) -> bool {
        let Some(id) = self.focused_window else {
            return false;
        };
        let Some(current) = self.windows.get(&id).map(|win| win.output.clone()) else {
            return false;
        };
        let next = self
            .outputs
            .keys()
            .find(|name| **name > current)
            .or_else(|| self.outputs.keys().next())
            .filter(|name| **name != current)
            .cloned();
        next.is_some_and(|next| self.send_window_to_output(id, &next))
    }

    /// Puts window `id` on output `target`, on the tags viewed there; see the module docs. A
    /// terminal it has taken the place of goes with it. `false`, changing nothing, if either
    /// does not exist, the window is not on screen, or it is there already.
    pub fn send_window_to_output(&mut self, id: u64, target: &str) -> bool {
        let Some((to, tags)) = self
            .outputs
            .get(target)
            .map(|out| (out.geometry, out.selected_tags))
        else {
            return false;
        };
        let Some(from) = self
            .windows
            .get(&id)
            .filter(|win| win.output != target && self.is_on_display(id))
            .map(|win| self.outputs.get(&win.output).map_or(to, |out| out.geometry))
        else {
            return false;
        };
        let was_focused = self.focused_window == Some(id);
        let (dx, dy) = (to.x.saturating_sub(from.x), to.y.saturating_sub(from.y));
        let shifted = |rect: Rect| Rect {
            x: rect.x.saturating_add(dx),
            y: rect.y.saturating_add(dy),
            ..rect
        };
        let (moved, terminal) = self.windows.get_mut(&id).map_or((None, None), |win| {
            target.clone_into(&mut win.output);
            target.clone_into(&mut win.origin_output);
            win.tags = tags;
            win.free_place = win.free_place.map(shifted);
            (
                Some(shifted(win.windowed_geometry())),
                win.swallows_terminal,
            )
        });
        if let Some(term) = terminal.and_then(|term| self.windows.get_mut(&term)) {
            target.clone_into(&mut term.output);
            target.clone_into(&mut term.origin_output);
            term.tags = tags;
        }
        // Only a floating window has a place of its own; it is kept in reach there.
        if let Some(place) = moved {
            let _ = self.set_floating_geometry(id, place);
        }
        if was_focused {
            self.focus_by_key(id);
        }
        self.ensure_focus_visible();
        self.relayout_all();
        true
    }

    /// One tap of `Super+Tab`: starts a cycle through the windows on screen (all outputs, most
    /// recently used first) unless one is going on, and focuses the next one in it, or with
    /// `backward` the previous one. Windows that left the screen meanwhile are passed.
    ///
    /// Until [`Self::end_window_switch`] the windows passed do not count as used, so a single
    /// tap followed by the end goes to the window used before, and the next single tap back.
    /// Any other action ends the cycle where it is. `false` if the focus did not move.
    ///
    /// Only windows on tags that are shown take part, as in `KWin` (current desktop, all
    /// screens): going to a hidden tag would change what the screen shows at every tap. The
    /// last-tags key and the urgent key go to other tags.
    pub fn switch_window(&mut self, backward: bool) -> bool {
        let mut switching = self.keys.switching.take().unwrap_or_else(|| {
            let current = self.focused_window.filter(|&id| self.is_on_display(id));
            let recent = self.focus_history.iter().rev();
            let order = recent
                .chain(self.window_order.iter())
                .copied()
                .filter(|&id| self.is_on_display(id));
            Switching {
                cycle: HoldCycle::new(current, order),
                history: self.focus_history.clone(),
                remembered: self
                    .outputs
                    .iter()
                    .map(|(name, out)| (name.clone(), out.last_focused_by_tag.clone()))
                    .collect(),
            }
        });
        let target = switching.cycle.step(!backward, |id| self.is_on_display(id));
        self.keys.switching = Some(switching);
        match target {
            Some(target) if self.focused_window != Some(target) => {
                self.focus_by_key(target);
                true
            }
            _ => false,
        }
    }

    /// Whether a `Super+Tab` cycle is going on.
    #[must_use]
    pub const fn is_switching_windows(&self) -> bool {
        self.keys.switching.is_some()
    }

    /// The windows of the cycle going on, most recently used first as they were at its start,
    /// and the one reached. For a window list on screen, which Trellis does not draw yet.
    #[must_use]
    pub fn window_switch_list(&self) -> Option<(&[u64], Option<u64>)> {
        let switching = self.keys.switching.as_ref()?;
        Some((switching.cycle.order(), switching.cycle.current()))
    }

    /// Ends the `Super+Tab` cycle. With `keep` the window reached becomes the most recently
    /// used one; without, the focus goes back to the window it started on, if that is still on
    /// screen. Either way the windows passed keep their old places in the history. Returns
    /// whether the focus moved (only without `keep`).
    pub fn end_window_switch(&mut self, keep: bool) -> bool {
        let Some(switching) = self.keys.switching.take() else {
            return false;
        };
        let back = switching
            .cycle
            .start()
            .filter(|&start| !keep && self.focused_window != Some(start))
            .filter(|&start| self.is_on_display(start));
        for (name, remembered) in switching.remembered {
            if let Some(out) = self.outputs.get_mut(&name) {
                out.last_focused_by_tag = remembered
                    .into_iter()
                    .filter(|(_, id)| self.windows.contains_key(id))
                    .collect();
            }
        }
        // Again, so that the window the user stopped on is the one remembered for its tags.
        if let Some(id) = back.or(self.focused_window) {
            self.focus_by_key(id);
        }
        self.focus_history =
            settled_history(&switching.history, &self.focus_history, self.focused_window);
        back.is_some()
    }

    /// Notes which tags every output shows, and which it showed before if that changed since
    /// the last call. To be called before a view changes.
    pub(super) fn settle_view_history(&mut self) {
        let outputs = &self.outputs;
        self.keys.views.retain(|name, _| outputs.contains_key(name));
        for (name, out) in outputs {
            let current = out.selected_tags;
            match self.keys.views.get_mut(name) {
                Some(view) if view.current != current => {
                    view.previous = Some(view.current);
                    view.current = current;
                }
                Some(_) => {}
                None => {
                    let view = ViewHistory {
                        current,
                        previous: None,
                    };
                    self.keys.views.insert(name.clone(), view);
                }
            }
        }
    }

    /// Views the tags that were viewed before on the focused output. `false`, changing nothing,
    /// if it never showed anything else.
    pub fn view_last_tags(&mut self) -> bool {
        self.settle_view_history();
        let previous = self
            .focused_output
            .as_ref()
            .and_then(|name| self.keys.views.get(name))
            .and_then(|view| view.previous);
        previous.is_some_and(|tags| {
            self.view_tags(tags);
            true
        })
    }

    /// Goes to the first window in tiling order that asks for attention, viewing its lowest tag
    /// if it is not shown. `false`, changing nothing, if none does.
    pub fn focus_urgent(&mut self) -> bool {
        let urgent = self.window_order.iter().copied().find(|id| {
            self.windows
                .get(id)
                .is_some_and(|w| w.urgent && w.swallowed_by.is_none() && !w.is_scratchpad_hidden())
        });
        urgent.is_some_and(|id| self.show_and_focus_window(id))
    }

    /// Ends a `Super+Tab` cycle before any action that is not another tap of it.
    pub(super) fn settle_window_switch(&mut self, next: &crate::actions::CompositorAction) {
        let tap =
            crate::actions::CompositorAction::Window(WindowAction::Switch { backward: false });
        let back =
            crate::actions::CompositorAction::Window(WindowAction::Switch { backward: true });
        if *next != tap && *next != back {
            let _ = self.end_window_switch(true);
        }
    }

    /// Carries out a window key.
    pub fn execute_window_action(&mut self, action: WindowAction) -> ActionOutcome {
        // As the older focus keys do: the windows come back first, and the next press goes on
        // from there.
        if matches!(action, WindowAction::Focus(_) | WindowAction::Switch { .. })
            && self.end_show_desktop_in_focus()
        {
            return ActionOutcome::RelayoutRequired;
        }
        let changed = match action {
            WindowAction::Focus(dir) => self.focus_in_direction(dir),
            WindowAction::Swap(dir) => self.swap_in_direction(dir),
            WindowAction::Resize(dir) => self.resize_focused(dir),
            WindowAction::EvenOut => self.even_out(),
            WindowAction::Turn => self.tell_layout_of_focused("turn"),
            WindowAction::NextOn(dir) => self.tell_layout_of_focused(match dir {
                Direction::Left => "side left",
                Direction::Right => "side right",
                Direction::Up => "side up",
                Direction::Down => "side down",
            }),
            WindowAction::SwapNext => self.swap_with_neighbour(true),
            WindowAction::SwapPrev => self.swap_with_neighbour(false),
            WindowAction::Promote => self.promote_focused(),
            WindowAction::SendToNextOutput => self.send_focused_to_next_output(),
            WindowAction::Switch { backward } => self.switch_window(backward),
            WindowAction::ViewLastTags => self.view_last_tags(),
            WindowAction::FocusUrgent => self.focus_urgent(),
            WindowAction::ToggleGroup => self.toggle_group(),
            WindowAction::Group(dir) => self.group_in_direction(dir),
            WindowAction::NextTab => self.step_tab(true),
            WindowAction::PrevTab => self.step_tab(false),
        };
        if changed {
            ActionOutcome::RelayoutRequired
        } else {
            ActionOutcome::NoOp
        }
    }

    /// Puts the new window `id` into the tiling order where `tiling.new_window` says; see the
    /// module docs for the windows that always go to the end.
    pub(super) fn place_in_tiling_order(&mut self, id: u64) {
        let end = self.window_order.len();
        let slot = self.new_window_slot(id);
        let chosen = self.focused_window_id().and_then(|id| self.next_before(id));
        if slot.is_some() && chosen.is_some() {
            self.layouts.beside = Some(id);
        }
        let slot = slot.unwrap_or(end);
        let slot = self
            .slot_by_rules(id, slot)
            .max(self.slot_behind_scene_master(id))
            .min(end);
        self.window_order.insert(slot, id);
    }

    /// Where in the tiling order the new window `id` goes, or `None` for the end.
    fn new_window_slot(&self, id: u64) -> Option<usize> {
        let win = self.windows.get(&id)?;
        if win.floating || win.scratchpad.is_some() || win.swallows_terminal.is_some() {
            return None;
        }
        let chosen = self.focused_window_id().and_then(|id| self.next_before(id));
        let wanted = match self.config.tiling.new_window {
            _ if chosen.is_some() => NewWindowPlacement::AfterFocused,
            // There the order says which tile is halved.
            NewWindowPlacement::End if self.layout_remembers(id) => {
                NewWindowPlacement::AfterFocused
            }
            wanted => wanted,
        };
        match wanted {
            NewWindowPlacement::End => None,
            NewWindowPlacement::Master => Some(0),
            NewWindowPlacement::AfterFocused => {
                let focused = self
                    .focused_window
                    .and_then(|focused| self.windows.get(&focused))
                    .filter(|f| {
                        !f.floating
                            && f.output == win.output
                            && f.tags.intersects(win.tags)
                            && self.is_on_display(f.id)
                    })?;
                let at = self.window_order.iter().position(|&w| w == focused.id)?;
                let before = self.next_before(focused.id).unwrap_or(false);
                Some(at.saturating_add(usize::from(!before)))
            }
        }
    }
}

#[cfg(test)]
mod tests;
