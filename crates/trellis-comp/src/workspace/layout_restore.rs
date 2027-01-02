//! What layouts remember, over a reload.
//!
//! Windows come back one by one, in any order, with new ids, and some never. What stays is the
//! slot each had in the tiling order. So the checkpoint has the layouts' memory with slots in
//! place of ids. Until all windows are back, a layout is asked each time with that memory and the
//! ids there are by now: it takes those that are missing for closed windows, so the others share
//! their room, and each one that comes finds its old place free. No layout has to know of this.
//!
//! A scene that starts is the same: its file has what the layout remembers, and its programs open
//! their windows when they are ready.

use std::time::{Duration, Instant};

use tracing::info;
use trellis_layout::Memory;

use trellis_proto::LayoutId;

use super::{CompositorCore, MemoryPlace};
use crate::reload::SavedLayoutMemory;
use crate::tags::TagMask;

/// A window that is not back by then is not waited for.
const WAIT: Duration = Duration::from_secs(60);
/// More workspaces than anybody has.
const MOST: usize = 64;
/// A program that a scene started may take longer.
const WAIT_FOR_SCENE: Duration = Duration::from_mins(2);
/// All memories in a checkpoint together ([`Memory::weight`]), a few hundred windows: too large a
/// checkpoint would be refused, and the windows are more important.
const MOST_BYTES: usize = 6 * 1024;
/// Ids from here on are no window's: slots that are still empty.
const MISSING: u64 = u64::MAX / 2;
/// Ids from here on are of windows that had no slot when the checkpoint was written.
const LOST: u64 = MISSING + MISSING / 2;

/// What a layout remembered, with slots for ids.
#[derive(Debug, Clone)]
pub(super) struct Expected {
    memory: Memory,
    until: Instant,
    /// Whether the slots are those of a scene, not of the time before a reload.
    of_scene: bool,
}

/// For the log: a tree that came back in another shape could not be explained without it. It
/// has numbers of windows, no names.
fn tell(what: &str, (output, tags, layout): &MemoryPlace, memory: &Memory) {
    let memory = serde_json::to_string(memory).unwrap_or_default();
    info!(%output, tags, %layout, memory, "what a layout remembers: {what}");
}

impl CompositorCore {
    /// What the layouts remember, for a [`crate::reload::ReloadCheckpoint`].
    #[must_use]
    pub fn saved_layout_memories(&self) -> Vec<SavedLayoutMemory> {
        // The slots the checkpoint gives the windows.
        let order: Vec<u64> = self
            .windows_with_tabs()
            .into_iter()
            .filter(|id| self.window_summary(*id).is_some())
            .collect();
        let slot = |id: u64| {
            let at = order.iter().position(|own| *own == id);
            at.and_then(|at| u64::try_from(at).ok())
                .unwrap_or_else(|| LOST.saturating_add(id % MISSING / 2))
        };
        let mut left = MOST_BYTES;
        let host = &self.layouts;
        let places = host.memory.keys().chain(host.expected.keys());
        let places: std::collections::BTreeSet<&MemoryPlace> = places.collect();
        let saved: Vec<SavedLayoutMemory> = places
            .into_iter()
            .take(MOST)
            .filter_map(|place| {
                let memory = self.as_it_is_now(place)?.renamed(slot)?;
                left = left.checked_sub(memory.weight())?;
                let (output, tags, layout) = place.clone();
                Some(SavedLayoutMemory {
                    output,
                    tags,
                    layout,
                    memory,
                })
            })
            .collect();
        for one in &saved {
            tell(
                "saved",
                &(one.output.clone(), one.tags, one.layout),
                &one.memory,
            );
        }
        saved
    }

    /// Gives the layouts back what they remembered, as soon as their windows are there.
    pub fn expect_layout_memories(&mut self, saved: &[SavedLayoutMemory]) {
        let until = Instant::now() + WAIT;
        self.layouts.expected = saved
            .iter()
            .take(MOST)
            .filter(|one| one.memory.fits())
            .map(|one| {
                let place = (one.output.clone(), one.tags, one.layout);
                let memory = one.memory.clone();
                tell("expected", &place, &memory);
                let expected = Expected {
                    memory,
                    until,
                    of_scene: false,
                };
                (place, expected)
            })
            .collect();
    }

    /// A scene starts on `tags` of `output`. What its layout there remembers, if the scene has
    /// that, is `memory`, with slots for the windows: [`Self::take_scene_slot`]. Those from
    /// [`Self::NOT_OF_SCENE`] on are of windows the scene does not have.
    pub fn expect_scene(&mut self, output: &str, tags: TagMask, memory: Option<Memory>) {
        for win in self.windows.values_mut() {
            if win.output == output && win.tags == tags {
                win.scene_slot = None;
            }
        }
        let Some(layout) = self.tag_arrangement(output, tags).map(|now| now.layout) else {
            return;
        };
        let place = (output.to_owned(), tags.bits(), layout);
        self.layouts.expected.remove(&place);
        if let Some(memory) = memory.filter(Memory::fits) {
            tell("of a scene", &place, &memory);
            let expected = Expected {
                memory,
                until: Instant::now() + WAIT_FOR_SCENE,
                of_scene: true,
            };
            self.layouts.expected.insert(place, expected);
        }
        self.relayout_all();
    }

    /// See [`Self::expect_scene`].
    pub const NOT_OF_SCENE: u64 = LOST;

    /// Window `id` is the one that has `slot` in the scene that was started on its tags. The
    /// scene's windows there get their order: first those with slot `master`, then by slot.
    pub fn take_scene_slot(&mut self, id: u64, slot: usize, master: Option<usize>) {
        let Some(win) = self.windows.get_mut(&id) else {
            return;
        };
        win.scene_slot = Some(slot);
        let (output, tags) = (win.output.clone(), win.tags);
        let mut own: Vec<(usize, u64)> = self
            .window_order
            .iter()
            .filter_map(|id| Some((*id, self.windows.get(id)?)))
            .filter(|(_, win)| win.output == output && win.tags == tags && win.is_present())
            .filter_map(|(id, win)| Some((win.scene_slot?, id)))
            .collect();
        // Two with one slot stay as they are: a splash screen and the window after it.
        own.sort_by_key(|&(slot, _)| (Some(slot) != master, slot));
        let order: Vec<u64> = own.into_iter().map(|(_, id)| id).collect();
        self.reorder(&order);
        self.relayout_all();
    }

    /// What `layout` remembers of the windows on `tags` of `output`.
    #[must_use]
    pub fn layout_memory(&self, output: &str, tags: TagMask, layout: LayoutId) -> Option<Memory> {
        self.as_it_is_now(&(output.to_owned(), tags.bits(), layout))
    }

    /// One window takes the other's place in everything the layouts remember: the tile of a group
    /// stays where it is, whichever of its tabs is shown.
    pub(in crate::workspace) fn trade_in_memories(&mut self, one: u64, other: u64) {
        for memory in self.layouts.memory.values_mut() {
            if !memory.is_about(|id| id == one || id == other) {
                continue;
            }
            let traded = memory.renamed(|id| match id {
                id if id == one => other,
                id if id == other => one,
                id => id,
            });
            if let Some(traded) = traded {
                *memory = traded;
            }
        }
    }

    /// What is remembered at `place`, and whether that is from before a reload.
    pub(super) fn remembered_at(&mut self, place: &MemoryPlace) -> (Memory, bool) {
        let memory = self.as_it_is_now(place).unwrap_or_default();
        let Some(expected) = self.layouts.expected.get(place) else {
            return (memory, false);
        };
        let missing = memory.is_about(|id| (MISSING..LOST).contains(&id));
        if !missing || Instant::now() >= expected.until {
            self.layouts.expected.remove(place);
            tell(if missing { "given up" } else { "back" }, place, &memory);
        }
        (memory, true)
    }

    /// The memory at `place` with the ids the windows have now.
    fn as_it_is_now(&self, place: &MemoryPlace) -> Option<Memory> {
        let Some(expected) = self.layouts.expected.get(place) else {
            return self.layouts.memory.get(place).cloned();
        };
        expected.memory.renamed(|slot| {
            if slot >= MISSING {
                return slot;
            }
            let back = self.windows.values().find(|win| {
                let own = if expected.of_scene {
                    // The tabs of a group have one slot; the one that is seen has the tile.
                    let here = win.tags.bits() == place.1 && win.output == place.0;
                    win.scene_slot.filter(|_| here && win.is_present())
                } else {
                    win.restore_slot
                };
                own.is_some_and(|own| u64::try_from(own) == Ok(slot))
            });
            back.map_or_else(|| MISSING.saturating_add(slot), |win| win.id)
        })
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ProtoError, Rect, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::workspace::NewWindowSpec;

    fn core() -> Result<CompositorCore, ProtoError> {
        let mut config = TrellisConfig::default();
        config.rules.clear();
        config.bar.enabled = false;
        let mut core = CompositorCore::new(config)?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
        );
        core.set_layout(LayoutId::literal("tree"));
        Ok(core)
    }

    fn open(core: &mut CompositorCore, app: &str) -> u64 {
        core.map_window(NewWindowSpec {
            app_id: app.to_owned(),
            title: app.to_owned(),
            initial_size: (800, 600),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        })
    }

    fn places(core: &CompositorCore, ids: &[u64]) -> Vec<Option<Rect>> {
        ids.iter().map(|id| core.place_of(*id)).collect()
    }

    fn come_back(core: &mut CompositorCore, slot: usize) -> u64 {
        // Another id than before.
        let passing = open(core, "passing");
        let id = open(core, "back");
        core.unmap_window(passing);
        core.apply_restored_window_placement(id, TagMask::TAG_ONE, slot, false, false, false);
        id
    }

    /// Where the windows were, and what the checkpoint has of it.
    type Arranged = (Vec<Option<Rect>>, Vec<SavedLayoutMemory>);

    /// Four windows, not one behind the other, and a border that was moved.
    fn arranged() -> Result<Arranged, Box<dyn std::error::Error>> {
        let mut core = core()?;
        let first = open(&mut core, "a");
        for (behind, app) in [(None, "b"), (Some(first), "c"), (Some(first), "d")] {
            if behind.is_some() {
                core.focus_window(behind);
            }
            let _ = open(&mut core, app);
        }
        core.adjust_mfact(0.15);
        let order = core.windows_with_tabs();
        let saved = core.saved_layout_memories();
        // As the file does.
        let saved = serde_json::from_str(&serde_json::to_string(&saved)?)?;
        Ok((places(&core, &order), saved))
    }

    #[test]
    fn every_window_finds_its_place_again_in_whatever_order_they_come()
    -> Result<(), Box<dyn std::error::Error>> {
        let (before, saved) = arranged()?;
        for slots in [[0, 1, 2, 3], [3, 1, 0, 2], [2, 3, 1, 0]] {
            let mut core = core()?;
            core.expect_layout_memories(&saved);
            let mut ids = [0; 4];
            for slot in slots {
                let id = come_back(&mut core, slot);
                if let Some(own) = ids.get_mut(slot) {
                    *own = id;
                }
                // Those that are there leave no hole.
                let area = |rect: Rect| u64::from(rect.width) * u64::from(rect.height);
                let there: Vec<u64> = ids.iter().copied().filter(|id| *id != 0).collect();
                let covered: u64 = places(&core, &there).into_iter().flatten().map(area).sum();
                assert!(covered > 1_800_000, "{slots:?}, {slot}: {covered}");
            }
            assert_eq!(places(&core, &ids), before, "{slots:?}");
            assert!(core.layouts.expected.is_empty(), "nothing to wait for");
        }
        Ok(())
    }

    #[test]
    fn a_scene_gives_every_window_its_place_in_whatever_order_they_come()
    -> Result<(), Box<dyn std::error::Error>> {
        let (before, saved) = arranged()?;
        let memory = saved.first().map(|one| one.memory.clone());
        for slots in [[0, 1, 2, 3], [3, 1, 0, 2], [2, 3, 1, 0]] {
            let mut core = core()?;
            // Two are there before it starts.
            let mut ids = [0; 4];
            for (at, slot) in slots.into_iter().enumerate() {
                if at < 2
                    && let Some(own) = ids.get_mut(slot)
                {
                    *own = open(&mut core, "a");
                }
            }
            let (output, tags) = core.output_view(None).ok_or("no screen")?;
            core.expect_scene(&output, tags, memory.clone());
            for slot in slots {
                let own = ids.get_mut(slot).ok_or("no slot")?;
                if *own == 0 {
                    *own = open(&mut core, "a");
                }
                core.take_scene_slot(*own, slot, Some(0));
            }
            assert_eq!(places(&core, &ids), before, "{slots:?}");
            assert!(core.layouts.expected.is_empty(), "nothing to wait for");
        }
        Ok(())
    }

    /// In zones the order of the tiles does not say where they are.
    #[test]
    fn windows_come_back_into_their_zones() -> Result<(), Box<dyn std::error::Error>> {
        let zoned = || -> Result<_, ProtoError> {
            let mut core = core()?;
            core.set_layout(LayoutId::literal("zones"));
            Ok(core)
        };
        let mut old = zoned()?;
        let first = open(&mut old, "a");
        let second = open(&mut old, "b");
        let place = |core: &CompositorCore, id| core.place_of(id).map(|rect| rect.x);
        let left = place(&old, first);
        // By the key for a trade: the one on the right is free, and then the middle.
        assert!(old.swap_in_direction(crate::direction::Direction::Right));
        old.focus_window(Some(first));
        assert!(old.swap_in_direction(crate::direction::Direction::Right));
        assert!(place(&old, first) > left && place(&old, second) > place(&old, first));
        let third = open(&mut old, "c");
        assert_eq!(place(&old, third), left);
        let order = old.windows_with_tabs();
        let before = places(&old, &order);
        let saved = old.saved_layout_memories();
        for slots in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let mut core = zoned()?;
            core.expect_layout_memories(&saved);
            let mut ids = [0; 3];
            for slot in slots {
                let id = come_back(&mut core, slot);
                *ids.get_mut(slot).ok_or("no slot")? = id;
            }
            assert_eq!(places(&core, &ids), before, "{slots:?}");
        }
        Ok(())
    }

    /// Three windows of one program on a workspace that is not in view, one border moved.
    #[test]
    fn a_hidden_workspace_has_its_tree_again_when_it_is_shown()
    -> Result<(), Box<dyn std::error::Error>> {
        let third = TagMask::from_tag(3).unwrap_or(TagMask::TAG_ONE);
        let mut old = core()?;
        old.set_layout(LayoutId::TILE);
        let _ = open(&mut old, "foot");
        old.view_tags(third);
        old.set_layout(LayoutId::literal("tree"));
        for _ in 0..3 {
            let _ = open(&mut old, "browser");
        }
        old.adjust_mfact(0.2);
        let order = old.windows_with_tabs();
        let before = places(&old, &order);
        old.view_tags(TagMask::TAG_ONE);
        let (tags, layout, mfact, nmaster) = old.primary_output_view();
        let per_tag = old.primary_output_per_tag_layouts();
        let saved = old.saved_layout_memories();
        for shown_early in [false, true] {
            let mut new = core()?;
            let tags = TagMask::from_raw(tags);
            new.restore_output_view(tags, layout, mfact, nmaster, &per_tag);
            new.expect_layout_memories(&saved);
            if shown_early {
                new.view_tags(third);
            }
            let mut ids = Vec::new();
            for (slot, tags) in [TagMask::TAG_ONE, third, third, third]
                .into_iter()
                .enumerate()
            {
                let id = open(&mut new, "browser");
                new.apply_restored_window_placement(id, tags, slot, false, false, true);
                ids.push(id);
            }
            new.view_tags(third);
            assert_eq!(
                places(&new, &ids).get(1..),
                before.get(1..),
                "{shown_early}"
            );
        }
        Ok(())
    }

    /// The user may look at the workspace, away, and at it again while its windows come, and may
    /// take one into use.
    #[test]
    fn nothing_the_user_looks_at_meanwhile_spoils_the_tree()
    -> Result<(), Box<dyn std::error::Error>> {
        let third = TagMask::from_tag(3).unwrap_or(TagMask::TAG_ONE);
        for dragged in [false, true] {
            let mut old = core()?;
            old.set_layout(LayoutId::TILE);
            let _ = open(&mut old, "foot");
            old.view_tags(third);
            old.set_layout(LayoutId::literal("tree"));
            let ids: Vec<u64> = (0..3).map(|_| open(&mut old, "browser")).collect();
            if dragged && let Some(last) = ids.last() {
                assert!(old.land_at(*last, (200.0, 1000.0)));
            }
            old.adjust_mfact(0.2);
            let before = places(&old, &old.windows_with_tabs());
            old.view_tags(TagMask::TAG_ONE);
            let (tags, layout, mfact, nmaster) = old.primary_output_view();
            let per_tag = old.primary_output_per_tag_layouts();
            let saved = old.saved_layout_memories();
            for (order, steps) in
                (0..6_usize).flat_map(|order| (0..256_u32).map(move |s| (order, s)))
            {
                let mut new = core()?;
                let tags = TagMask::from_raw(tags);
                new.restore_output_view(tags, layout, mfact, nmaster, &per_tag);
                new.expect_layout_memories(&saved);
                let orders = [
                    [1, 2, 3],
                    [1, 3, 2],
                    [2, 1, 3],
                    [2, 3, 1],
                    [3, 1, 2],
                    [3, 2, 1],
                ];
                let slots = orders.get(order).copied().unwrap_or([1, 2, 3]);
                let mut back = [0; 4];
                for (at, slot) in slots.into_iter().chain([0]).enumerate() {
                    let look = (steps >> (2 * at)) & 3;
                    new.view_tags(if look & 1 == 0 {
                        TagMask::TAG_ONE
                    } else {
                        third
                    });
                    let id = open(&mut new, "browser");
                    let tags = if slot == 0 { TagMask::TAG_ONE } else { third };
                    new.apply_restored_window_placement(
                        id,
                        tags,
                        slot,
                        false,
                        false,
                        look & 2 != 0,
                    );
                    let _ = new.set_frame_limits(id, (300, 200), (0, 0));
                    if look & 2 != 0 {
                        new.focus_window(Some(id));
                    }
                    if let Some(own) = back.get_mut(slot) {
                        *own = id;
                    }
                }
                new.view_tags(third);
                let after = places(&new, &back);
                assert_eq!(
                    after.get(1..),
                    before.get(1..),
                    "{dragged} {slots:?} {steps:b}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn another_reload_before_all_are_back_loses_nothing() -> Result<(), Box<dyn std::error::Error>>
    {
        let (before, saved) = arranged()?;
        // On a workspace that was not looked at since.
        let mut between = core()?;
        between.view_tags(TagMask::from_tag(2).unwrap_or(TagMask::TAG_ONE));
        between.expect_layout_memories(&saved);
        for slot in 0..4 {
            let _ = come_back(&mut between, slot);
        }
        let again = between.saved_layout_memories();
        let mut core = core()?;
        core.expect_layout_memories(&again);
        let ids: Vec<u64> = (0..4).map(|slot| come_back(&mut core, slot)).collect();
        assert_eq!(places(&core, &ids), before);
        Ok(())
    }

    #[test]
    fn a_window_that_stays_away_is_not_waited_for() -> Result<(), Box<dyn std::error::Error>> {
        let (_, saved) = arranged()?;
        let mut core = core()?;
        core.expect_layout_memories(&saved);
        let one = come_back(&mut core, 0);
        let other = come_back(&mut core, 3);
        assert!(!core.layouts.expected.is_empty());
        for expected in core.layouts.expected.values_mut() {
            expected.until = Instant::now();
        }
        core.focus_window(Some(one));
        let new = open(&mut core, "new");
        assert!(core.layouts.expected.is_empty());
        let shape = places(&core, &[one, other, new]);
        core.view_tags(TagMask::from_tag(2).unwrap_or(TagMask::TAG_ONE));
        core.view_tags(TagMask::TAG_ONE);
        assert_eq!(places(&core, &[one, other, new]), shape);
        // Moving a border ends the wait too.
        let mut core = self::core()?;
        core.expect_layout_memories(&saved);
        let (_, _) = (come_back(&mut core, 0), come_back(&mut core, 1));
        core.adjust_mfact(-0.1);
        assert!(core.layouts.expected.is_empty());
        Ok(())
    }

    #[test]
    fn a_group_stays_in_its_place_when_a_new_window_joins_it() -> Result<(), ProtoError> {
        let mut core = core()?;
        let browser = open(&mut core, "browser");
        let terminal = open(&mut core, "terminal");
        let before = places(&core, &[browser, terminal]);
        // It opens beside the browser, which is in use, and a rule puts it with the terminal.
        core.focus_window(Some(browser));
        let new = open(&mut core, "terminal");
        core.join(new, terminal);
        core.relayout_all();
        let now = places(&core, &[browser, new]);
        assert_eq!(now.first(), before.first(), "the browser stays");
        let sides = |at: Option<&Option<Rect>>| at.copied().flatten().map(|r| (r.x, r.width));
        assert_eq!(sides(now.get(1)), sides(before.get(1)));
        // The other tab has the same tile.
        assert!(core.step_tab(true));
        assert_eq!(places(&core, &[browser, terminal]), now);
        Ok(())
    }

    #[test]
    fn moved_borders_are_there_again_after_another_layout() -> Result<(), ProtoError> {
        let mut core = core()?;
        let left = open(&mut core, "a");
        let right = open(&mut core, "b");
        let below = open(&mut core, "c");
        core.focus_window(Some(left));
        let last = open(&mut core, "d");
        let all = [left, last, right, below];
        for _ in 0..3 {
            core.adjust_mfact(0.05);
        }
        core.even_out();
        let even = places(&core, &all);
        let width = |at: Option<&Option<Rect>>| at.copied().flatten().map(|at| at.width);
        assert_eq!(width(even.first()), width(even.get(2)), "both halves");
        for _ in 0..3 {
            core.adjust_mfact(0.05);
        }
        let uneven = places(&core, &all);
        let share = uneven
            .first()
            .copied()
            .flatten()
            .map(|at| at.width * 100 / 1920);
        assert!(
            share.is_some_and(|share| (63..=65).contains(&share)),
            "{share:?}"
        );
        for (away, back) in [(true, false), (false, true)] {
            assert!(core.step_layout_on("eDP-1", away));
            assert_ne!(places(&core, &all), uneven);
            assert!(core.step_layout_on("eDP-1", back));
            assert_eq!(places(&core, &all), uneven, "{away}");
        }
        core.unmap_window(last);
        let now = places(&core, &[left, right, below]);
        assert_eq!(now.get(1..), uneven.get(2..), "the others stay");
        assert_eq!(width(now.first()), width(uneven.first()));
        Ok(())
    }

    #[test]
    fn a_dragged_tile_lands_where_it_was_shown_to() -> Result<(), ProtoError> {
        let mut core = core()?;
        let elsewhere = open(&mut core, "elsewhere");
        core.send_focused_to_tags(TagMask::from_tag(2).unwrap_or(TagMask::TAG_ONE));
        let all: Vec<u64> = ["a", "b", "c"].map(|app| open(&mut core, app)).to_vec();
        let &[left, above, below] = all.as_slice() else {
            return Ok(());
        };
        let before = places(&core, &all);
        for to in [
            (200.0, 540.0),
            (500.0, 540.0),
            (500.0, 100.0),
            (15.0, 540.0),
        ] {
            let mut core = core.clone();
            let (shown, others) = core.landing_at(below, to).unzip();
            assert!(shown.is_some(), "{to:?}");
            assert_eq!(places(&core, &all), before, "only shown");
            assert!(core.land_at(below, to));
            assert_eq!(core.place_of(below), shown, "{to:?}");
            assert_ne!(places(&core, &all), before, "{to:?}");
            // So do the others, and the outlines had all that move.
            let mut moved: Vec<Rect> = places(&core, &[left, above])
                .into_iter()
                .zip(&before)
                .filter(|(now, before)| now != *before)
                .filter_map(|(now, _)| now)
                .collect();
            let mut others = others.unwrap_or_default();
            let key = |at: &Rect| (at.x, at.y);
            moved.sort_by_key(key);
            others.sort_by_key(key);
            assert_eq!(others, moved, "{to:?}");
            // It is no passing thing, and the others know.
            core.relayout_all();
            assert_eq!(core.place_of(below), shown);
            core.view_tags(TagMask::from_tag(2).unwrap_or(TagMask::TAG_ONE));
            assert!(core.place_of(elsewhere).is_some());
        }
        // On its own tile nothing happens; nor in a layout without a memory.
        let own = before.get(2).copied().flatten().unwrap_or_default();
        let middle = (
            f64::from(own.width).mul_add(0.5, f64::from(own.x)),
            f64::from(own.height).mul_add(0.5, f64::from(own.y)),
        );
        assert_eq!(core.landing_at(below, middle), None);
        assert!(!core.land_at(below, middle));
        core.set_layout(LayoutId::literal("tile"));
        assert!(!core.lands_on_release(left) && !core.land_at(above, (200.0, 540.0)));
        Ok(())
    }
}
