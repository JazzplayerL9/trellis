//! Where the window rules ([`crate::rules`]) put a window when it opens: its frame if it floats,
//! its slot if it is tiled, and the tabs it joins.
//!
//! - A rule for the master area is kept like a scene's ([`super::scene_place`]): windows that
//!   open later go behind it, and a second window of the rule goes behind the first.
//! - A rule for the side holds as long as another window can have the master area. Alone, the
//!   window has it all, and makes room for the next one.
//! - A rule for tabs brings a window to the ones the same rule opened on its workspace, wherever
//!   the focus is. The first stays an ordinary window until the second comes.
//!
//! A scene's own places come before the rules, as what a program is started with does in Awesome.

use trellis_proto::Rect;
use trellis_proto::window_place::{FloatPlace, Spot, TileSlot};

use super::{CompositorCore, NewWindowSpec};
use crate::layout::center_rect;
use crate::rules::{JoinTabs, RuleDecision, WindowKind};

impl CompositorCore {
    fn rules_for(&self, id: u64) -> Option<RuleDecision> {
        let win = self.windows.get(&id)?;
        Some(
            self.rules
                .evaluate(&win.app_id, &win.title, WindowKind::Normal),
        )
    }

    /// How far from the edges a rule puts a floating window: where the tiles end.
    pub(super) fn float_margin(&self) -> u32 {
        u32::from(self.config.tiling.outer_gap_px)
    }

    /// The frame of a new window: where it is now, and where the rules want it to float.
    pub(super) fn opening_frame(
        &self,
        rules: &RuleDecision,
        spec: &NewWindowSpec,
        area: Rect,
    ) -> (Rect, Option<Rect>) {
        let own = spec.initial_size;
        let by_rule = (spec.kind != WindowKind::DialogOrModal)
            .then(|| rules.frame(area, own, self.float_margin()))
            .flatten();
        let now = match by_rule {
            Some(frame) if rules.floating => frame,
            _ if rules.floating && rules.center_on_map => center_rect(area, own.0, own.1),
            _ => Rect {
                width: own.0,
                height: own.1,
                ..area
            },
        };
        (now, by_rule)
    }

    /// The frame the rules give window `id`, of size `own` unless they name one, within the
    /// sizes it can have. `None` if they say nothing about it.
    pub(super) fn frame_by_rules(&self, id: u64, own: (u32, u32)) -> Option<Rect> {
        let (area, rules) = (self.work_area_of(id)?, self.rules_for(id)?);
        let win = self.windows.get(&id)?;
        let wanted = rules.frame(area, own, self.float_margin())?;
        let allowed = |side: u32, least: u32, most: u32| {
            let most = if most == 0 { u32::MAX } else { most };
            side.min(most).max(least)
        };
        let size = (
            allowed(wanted.width, win.least.0, win.most.0),
            allowed(wanted.height, win.least.1, win.most.1),
        );
        if size == (wanted.width, wanted.height) {
            return Some(wanted);
        }
        let centre = FloatPlace::Spot(Spot::Center);
        let place = rules.place.unwrap_or(centre);
        Some(place.frame(area, size, self.float_margin()))
    }

    /// The same for a window that decides its own `size`.
    pub(super) fn place_by_rules(&self, id: u64, size: (u32, u32)) -> Option<Rect> {
        let area = self.work_area_of(id)?;
        let place = self.rules_for(id)?.place?;
        Some(place.frame(area, size, self.float_margin()))
    }

    /// Where in the tiling order the new window `id` goes, which would go to `slot`.
    pub(super) fn slot_by_rules(&self, id: u64, slot: usize) -> usize {
        let Some(win) = self
            .windows
            .get(&id)
            .filter(|win| !win.floating && win.scratchpad.is_none())
            .filter(|win| win.swallows_terminal.is_none())
        else {
            return slot;
        };
        let place_of = |peer: u64| self.window_order.iter().position(|&w| w == peer);
        // It is not in the order yet, so these are the others.
        let peers = self.tiled_peers(id);
        match win.slot {
            Some(TileSlot::Master) => 0,
            Some(TileSlot::Side) => {
                let masters = self.outputs.get(&win.output).map_or(1, |out| out.nmaster);
                let last = usize::from(masters).min(peers.len()).checked_sub(1);
                last.and_then(|last| peers.get(last).copied())
                    .and_then(place_of)
                    .map_or(slot, |at| slot.max(at.saturating_add(1)))
            }
            None => {
                let is_beside = |peer: &u64| {
                    self.windows
                        .get(peer)
                        .is_some_and(|win| win.slot == Some(TileSlot::Side))
                };
                let room = peers
                    .first()
                    .copied()
                    .filter(|_| peers.iter().all(is_beside));
                room.and_then(place_of).map_or(slot, |at| slot.min(at))
            }
        }
    }

    /// The new window `id` becomes a tab where the rules say so, or else of the group it was
    /// opened from ([`Self::join_opener`]). Without an `opener` it did not get the focus, and
    /// waits behind the tab that is shown. `true` if it became one.
    pub fn join_by_rules(&mut self, id: u64, opener: Option<u64>) -> bool {
        let wanted = self.rules_for(id).map(|rules| rules.tabs);
        let partner = match wanted {
            None | Some(JoinTabs::Never) => return false,
            Some(JoinTabs::OfOpener) => None,
            Some(JoinTabs::OfRule(rule)) => self.tab_partner(id, rule, opener),
        };
        let Some(partner) = partner else {
            return self.join_opener(id, opener);
        };
        self.join(id, partner);
        if opener.is_none() {
            let _ = self.show_tab(partner);
        }
        self.relayout_all();
        true
    }

    /// A tile where the new window `id` is that `rule` opened, or a group with such a tab: the
    /// one it was opened from, or else the one that had the focus last.
    fn tab_partner(&self, id: u64, rule: usize, opener: Option<u64>) -> Option<u64> {
        let new = self.windows.get(&id).filter(|new| {
            !new.floating && new.swallows_terminal.is_none() && self.may_be_grouped(id)
        })?;
        if self.tabs_of(id).is_some() {
            return None;
        }
        let same_rule = |tab: u64| {
            self.rules_for(tab)
                .is_some_and(|rules| rules.tabs == JoinTabs::OfRule(rule))
        };
        let fits = |&other: &u64| {
            other != id
                && self.may_be_grouped(other)
                && self.windows.get(&other).is_some_and(|old| {
                    !old.floating
                        && !old.behind_tab
                        && old.output == new.output
                        && old.tags == new.tags
                })
                && self.tabs_of(other).map_or_else(
                    || same_rule(other),
                    |(tabs, _)| tabs.iter().any(|&tab| same_rule(tab)),
                )
        };
        let recent = self.focus_history.iter().rev().copied();
        opener
            .into_iter()
            .chain(recent)
            .chain(self.window_order.iter().rev().copied())
            .find(fits)
    }
}

#[cfg(test)]
mod tests;
