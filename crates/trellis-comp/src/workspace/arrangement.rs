//! How the windows are arranged, to put it back later: the undo for the start of a scene.
//!
//! It is taken before and after, so that only what was done in between is put back, and of that only
//! what nobody changed since. Windows that opened meanwhile stay where they are.
//!
//! # Research (Rule #0)
//! No desktop that was looked at undoes an arrangement. From text editors (known behaviour): an undo
//! takes back one whole step, and what came later is not lost with it.

use std::collections::{BTreeMap, BTreeSet};

use trellis_layout::Memory;
use trellis_proto::ai_actions::WindowMove;
use trellis_proto::window_place::TileSlot;

use super::{CompositorCore, TagLayoutState, layouts::MemoryPlace};
use crate::tags::TagMask;

/// Everything about the windows that the start of a scene can change.
#[derive(Debug, Clone)]
pub struct Arrangement {
    shown: BTreeMap<String, TagMask>,
    layouts: BTreeMap<(String, u16), TagLayoutState>,
    windows: BTreeMap<u64, Place>,
    order: Vec<u64>,
    memory: BTreeMap<MemoryPlace, Memory>,
    focused: Option<u64>,
    /// The screen in use.
    screen: Option<String>,
}

/// Where one window is.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    output: String,
    tags: TagMask,
    weight: f32,
    slot: Option<TileSlot>,
    /// The tabs of its tile, and the one that is seen.
    tabs: Option<(Vec<u64>, u64)>,
}

impl Arrangement {
    fn tabs_of(&self, id: u64) -> Option<&(Vec<u64>, u64)> {
        self.windows.get(&id)?.tabs.as_ref()
    }

    fn tags_of(&self, id: u64) -> Option<TagMask> {
        Some(self.windows.get(&id)?.tags)
    }
}

impl CompositorCore {
    /// How everything is arranged now.
    #[must_use]
    pub fn arrangement(&self) -> Arrangement {
        let mut layouts = BTreeMap::new();
        for out in self.outputs.values() {
            let known = out.per_tag_layout.keys().copied();
            for bits in known.chain([out.selected_tags.bits()]) {
                if let Some(state) = self.tag_arrangement(&out.name, TagMask::from_raw(bits)) {
                    layouts.insert((out.name.clone(), bits), state);
                }
            }
        }
        let place = |(&id, win): (&u64, &super::ManagedWindow)| {
            let place = Place {
                output: win.output.clone(),
                tags: win.tags,
                weight: win.weight,
                slot: win.slot,
                tabs: self.tabs_of(id).map(|(tabs, shown)| (tabs.to_vec(), shown)),
            };
            (id, place)
        };
        Arrangement {
            shown: self
                .outputs
                .values()
                .map(|out| (out.name.clone(), out.selected_tags))
                .collect(),
            layouts,
            windows: self.windows.iter().map(place).collect(),
            order: self.window_order.clone(),
            memory: self.layouts.memory.clone(),
            focused: self.focused_window,
            screen: self.focused_output.clone(),
        }
    }

    /// Puts back what changed from `before` to `after`, unless it was changed since.
    pub fn undo_arrangement(&mut self, before: &Arrangement, after: &Arrangement) {
        let now = self.arrangement();
        let moved: Vec<(u64, &Place)> = before
            .windows
            .iter()
            .filter(|&(id, was)| {
                after.windows.get(id).is_some_and(|then| {
                    then != was && then.output == was.output && now.tags_of(*id) == Some(then.tags)
                })
            })
            .map(|(&id, was)| (id, was))
            .collect();
        let mut workspaces: BTreeSet<(String, u16)> = BTreeSet::new();
        for &(id, was) in &moved {
            let there = after.tags_of(id).into_iter().chain([was.tags]);
            workspaces.extend(there.map(|tags| (was.output.clone(), tags.bits())));
        }
        for (place, then) in &after.layouts {
            if before.layouts.get(place) != Some(then) && now.layouts.get(place) == Some(then) {
                self.put_back_layout(place, before.layouts.get(place).copied());
                workspaces.insert(place.clone());
            }
        }
        for &(id, was) in &moved {
            let same_tabs = now.tabs_of(id) == after.tabs_of(id);
            self.put_back_window(id, was, same_tabs);
        }
        for &(id, was) in &moved {
            let Some((tabs, shown)) = &was.tabs else {
                continue;
            };
            // One of them may be with others since.
            if tabs
                .iter()
                .any(|&tab| now.tabs_of(tab) != after.tabs_of(tab))
            {
                continue;
            }
            let all: Vec<(u64, usize)> = tabs.iter().copied().zip(0..).collect();
            if let Some(index) = tabs.iter().position(|&tab| tab == id) {
                self.gather_tab(id, index, *shown == id, &all);
            }
        }
        // Last: a tile that gets its tabs back takes over the slot of one of them.
        for &(id, was) in &moved {
            let (Some(then), Some(is)) = (after.windows.get(&id), now.windows.get(&id)) else {
                continue;
            };
            if let Some(win) = self.windows.get_mut(&id) {
                if is.weight.to_bits() == then.weight.to_bits() {
                    win.weight = was.weight;
                }
                if is.slot == then.slot {
                    win.slot = was.slot;
                }
            }
        }
        self.put_back_order(&before.order, &workspaces);
        for workspace in &workspaces {
            self.put_back_memory(workspace, &before.memory);
        }
        for (output, &was) in &before.shown {
            let then = after.shown.get(output);
            if then != Some(&was) && now.shown.get(output) == then {
                let _ = self.view_tags_on(output, was);
            }
        }
        // To look at another workspace is to use its screen; here that is not meant.
        let screen = if now.screen == after.screen {
            &before.screen
        } else {
            &now.screen
        };
        if screen
            .as_ref()
            .is_some_and(|name| self.outputs.contains_key(name))
        {
            self.focused_output.clone_from(screen);
        }
        let seen = |id: &u64| {
            self.windows
                .get(id)
                .is_some_and(|win| self.is_window_visible_on(*id, &win.output))
        };
        if let Some(id) = before.focused.filter(seen) {
            self.focus_window(Some(id));
        }
        self.ensure_focus_visible();
        self.relayout_all();
    }

    fn put_back_window(&mut self, id: u64, was: &Place, same_tabs: bool) {
        let tabs = self.tabs_of(id).map(|(tabs, shown)| (tabs.to_vec(), shown));
        if same_tabs && tabs != was.tabs {
            let _ = self.take_out(id, true);
            let _ = self.leave_group(id);
        }
        if self
            .windows
            .get(&id)
            .is_some_and(|win| win.tags != was.tags)
        {
            let _ = self.place_window(&WindowMove {
                window_id: id,
                tag_mask: Some(was.tags.bits()),
                ..WindowMove::default()
            });
        }
    }

    /// `None` for a workspace that had nothing of its own: it follows the settings again.
    fn put_back_layout(&mut self, (output, bits): &(String, u16), was: Option<TagLayoutState>) {
        let now = was.unwrap_or(TagLayoutState {
            layout: trellis_proto::LayoutId::TILE,
            mfact: self.config.tiling.mfact,
            nmaster: self.config.tiling.nmaster,
        });
        let Some(out) = self.outputs.get_mut(output) else {
            return;
        };
        if was.is_some() {
            out.per_tag_layout.insert(*bits, now);
        } else {
            out.per_tag_layout.remove(bits);
        }
        if out.selected_tags.bits() == *bits {
            out.layout = now.layout;
            out.mfact = now.mfact;
            out.nmaster = now.nmaster;
        }
    }

    /// The windows of `workspaces` as they were in `order`, and behind them what is new.
    fn put_back_order(&mut self, order: &[u64], workspaces: &BTreeSet<(String, u16)>) {
        let mut there: Vec<u64> = self
            .window_order
            .iter()
            .copied()
            .filter(|id| {
                self.windows
                    .get(id)
                    .is_some_and(|win| workspaces.contains(&(win.output.clone(), win.tags.bits())))
            })
            .collect();
        there.sort_by_key(|id| order.iter().position(|one| one == id).unwrap_or(usize::MAX));
        self.reorder(&there);
    }

    fn put_back_memory(
        &mut self,
        (output, bits): &(String, u16),
        was: &BTreeMap<MemoryPlace, Memory>,
    ) {
        let own = |place: &MemoryPlace| place.0 == *output && place.1 == *bits;
        // Nor is anything of the scene still to come there.
        self.expect_scene(output, TagMask::from_raw(*bits), None);
        let memory = &mut self.layouts.memory;
        memory.retain(|place, _| !own(place));
        let before = was.iter().filter(|(place, _)| own(place));
        memory.extend(before.map(|(place, memory)| (place.clone(), memory.clone())));
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{LayoutId, ProtoError, Rect, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::workspace::NewWindowSpec;

    const OUTPUT: &str = "eDP-1";
    const FOUR: TagMask = TagMask::from_raw(0b1000);

    fn open(core: &mut CompositorCore, app_id: &str) -> u64 {
        core.map_window(NewWindowSpec {
            app_id: app_id.to_owned(),
            title: String::new(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        })
    }

    /// Three windows in `layout`, the last two as tabs of one tile if `tabs`.
    fn desk(layout: LayoutId, tabs: bool) -> Result<(CompositorCore, [u64; 3]), ProtoError> {
        let mut core = CompositorCore::new(TrellisConfig::default())?;
        let screen = Rect {
            x: 0,
            y: 0,
            width: 1200,
            height: 900,
        };
        core.connect_output(OUTPUT, screen);
        assert!(core.set_layout_of(OUTPUT, TagMask::TAG_ONE, layout));
        let all = ["a", "b", "c"].map(|app| open(&mut core, app));
        if tabs {
            core.gather_tab(all[2], 1, true, &[(all[1], 0)]);
            core.relayout_all();
        }
        Ok((core, all))
    }

    /// What can be seen of it.
    fn picture(core: &CompositorCore) -> Vec<(u64, u16, Rect)> {
        let wm = core.export_wm_state();
        let windows = wm.windows.iter().chain(&wm.hidden_tabs);
        let mut all: Vec<_> = windows.map(|w| (w.id, w.tag_mask, w.geometry)).collect();
        all.sort_by_key(|one| one.0);
        all
    }

    /// As the start of a scene does.
    fn start(core: &mut CompositorCore, window: u64) -> (Arrangement, Arrangement) {
        let before = core.arrangement();
        assert!(core.set_layout_of(OUTPUT, FOUR, LayoutId::MONOCLE));
        core.arrange_tags(OUTPUT, FOUR, Some(70), Some(2));
        assert!(core.settle_in_scene(window, FOUR, true, &[]));
        core.view_tags_on(OUTPUT, FOUR);
        core.relayout_all();
        (before, core.arrangement())
    }

    #[test]
    fn all_of_it_is_put_back_in_every_layout() -> Result<(), ProtoError> {
        for layout in [LayoutId::TILE, LayoutId::literal("tree"), LayoutId::MONOCLE] {
            for tabs in [false, true] {
                for which in 0..3 {
                    let (mut core, all) = desk(layout, tabs)?;
                    let Some(&window) = all.get(which) else {
                        continue;
                    };
                    let (was, view) = (picture(&core), core.primary_output_view());
                    let (focus, four) =
                        (core.focused_window_id(), core.tag_arrangement(OUTPUT, FOUR));
                    let (before, after) = start(&mut core, window);
                    assert_ne!(picture(&core), was);
                    core.undo_arrangement(&before, &after);
                    let what = format!("{layout} {tabs} {which}");
                    assert_eq!(picture(&core), was, "{what}");
                    assert_eq!(core.primary_output_view(), view, "{what}");
                    assert_eq!(core.focused_window_id(), focus, "{what}");
                    assert_eq!(core.tag_arrangement(OUTPUT, FOUR), four, "{what}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_new_group_of_the_user_stays() -> Result<(), ProtoError> {
        let (mut core, [_, b, c]) = desk(LayoutId::TILE, true)?;
        let (before, after) = start(&mut core, b);
        core.view_tags_on(OUTPUT, TagMask::TAG_ONE);
        let new = open(&mut core, "new");
        core.gather_tab(new, 1, true, &[(c, 0)]);
        let group = core.tabs_of(c).map(|(tabs, shown)| (tabs.to_vec(), shown));
        assert!(group.as_ref().is_some_and(|group| group.0.len() == 2));
        core.undo_arrangement(&before, &after);
        let now = core.tabs_of(c).map(|(tabs, shown)| (tabs.to_vec(), shown));
        assert_eq!(now, group);
        assert!(core.tabs_of(b).is_none_or(|(tabs, _)| tabs.len() == 1));
        Ok(())
    }

    #[test]
    fn what_came_later_stays() -> Result<(), ProtoError> {
        let (mut core, [a, b, _]) = desk(LayoutId::TILE, false)?;
        let (before, after) = start(&mut core, a);
        let new = open(&mut core, "new");
        // The user moves the same window on, closes another and looks elsewhere.
        let two = TagMask::from_raw(0b10);
        assert!(core.settle_in_scene(a, two, false, &[]));
        core.unmap_window(b);
        core.view_tags_on(OUTPUT, two);
        core.undo_arrangement(&before, &after);
        let tags = |id| core.window_placement(id).map(|place| place.tags);
        assert_eq!((tags(a), tags(b)), (Some(two), None));
        assert_eq!(tags(new), Some(FOUR));
        assert_eq!(core.output_view(None).map(|view| view.1), Some(two));
        Ok(())
    }
}
