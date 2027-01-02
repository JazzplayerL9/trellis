//! The core's side of tiling layouts: which ones there are, which one a workspace starts in,
//! and asking `trellis-layout` for the rectangles.
//!
//! The layouts themselves, the gap rule and the check of every answer live in the
//! `trellis-layout` crate; see its docs for the research. This module only gathers what that
//! crate has to know (the tiles on screen in tiling order, which one has the keyboard, the
//! workspace's parameters) and keeps what comes back besides rectangles: the tile to draw on
//! top.
//!
//! A layout name the registry does not have (a typing mistake in the settings, a checkpoint
//! from a version with other layouts) never reaches a workspace: it becomes `tile`, and the
//! log says so once.

use std::collections::{BTreeMap, BTreeSet};

use tracing::warn;
use trellis_layout::{
    Edges, Fill, Gaps, Info, LayoutError, Memory, Params, Registry, Request, Tile,
};
use trellis_proto::config::{MasterFill, TilingConfig};
use trellis_proto::layout_request::{LayoutChange, LayoutRequest};
use trellis_proto::{LayoutId, Rect};

use super::{CompositorCore, ManagedOutput};
use layout_restore::Expected;

#[path = "layout_restore.rs"]
mod layout_restore;

/// What is left of a tile beside a window that needs much room (sway's least sizes).
const LEAST_TILE: (u32, u32) = (75, 50);

/// An output, the tags in view there and the layout: each has a memory of its own, so a layout
/// that was left for another one finds everything as it was.
pub(super) type MemoryPlace = (String, u16, LayoutId);

/// What a layout is asked about, apart from its memory.
struct Asked {
    work_area: Rect,
    output: Rect,
    tiles: Vec<Tile>,
    focused: Option<usize>,
    params: Params,
    gaps: Gaps,
}

impl Asked {
    fn request<'a>(&'a self, memory: &'a Memory) -> Request<'a> {
        Request {
            work_area: self.work_area,
            output: self.output,
            tiles: &self.tiles,
            focused: self.focused,
            params: &self.params,
            memory,
            gaps: self.gaps,
        }
    }
}

/// What the core keeps about layouts.
#[derive(Debug, Clone)]
pub(super) struct LayoutHost {
    /// The layouts on offer.
    pub(super) registry: Registry,
    /// Per output, the tile its layout wants drawn above the other tiles.
    tops: BTreeMap<String, u64>,
    /// The place of each tile; see [`CompositorCore::place_of`].
    places: BTreeMap<u64, Rect>,
    /// What layouts remember.
    pub(super) memory: BTreeMap<MemoryPlace, Memory>,
    /// What they remembered before a reload, until the windows are back.
    expected: BTreeMap<MemoryPlace, Expected>,
    /// What one remembered when the drag of a border began.
    held: Memory,
    /// The last window that opened on a side the user had chosen.
    pub(super) beside: Option<u64>,
    /// Layout names already complained about, so the log has each once.
    reported: BTreeSet<LayoutId>,
}

impl Default for LayoutHost {
    fn default() -> Self {
        Self {
            registry: Registry::builtin(),
            tops: BTreeMap::new(),
            places: BTreeMap::new(),
            memory: BTreeMap::new(),
            expected: BTreeMap::new(),
            held: Memory::default(),
            beside: None,
            reported: BTreeSet::new(),
        }
    }
}

/// `wanted` if the registry has it, else `tile`.
pub(super) fn known_or_tile(registry: &Registry, wanted: LayoutId) -> LayoutId {
    if registry.contains(wanted) {
        wanted
    } else {
        // Written by hand: `Tile-Left`, `max`.
        registry.resolve(wanted.as_str()).unwrap_or(LayoutId::TILE)
    }
}

/// The layout a workspace showing `tag_mask` starts in, by the settings.
pub(super) fn starting_layout(
    tiling: &TilingConfig,
    registry: &Registry,
    tag_mask: u16,
) -> LayoutId {
    known_or_tile(registry, tiling.layout_for_tags(tag_mask))
}

impl CompositorCore {
    /// The layouts on offer, in the order a chooser shows them.
    #[must_use]
    pub const fn layout_registry(&self) -> &Registry {
        &self.layouts.registry
    }

    /// Offers the layouts of `registry` from now on. A workspace whose layout is gone starts
    /// again in the one the settings give it; so does one that had `tile` only because the
    /// settings name a layout that was not there yet.
    pub fn set_layout_registry(&mut self, registry: Registry) {
        let before = std::mem::replace(&mut self.layouts.registry, registry);
        self.layouts.reported.clear();
        let registry = &self.layouts.registry;
        let tiling = &self.config.tiling;
        let follow = |tags: u16, layout: &mut LayoutId| {
            let was = starting_layout(tiling, &before, tags);
            let is = starting_layout(tiling, registry, tags);
            if !registry.contains(*layout) || (was != is && *layout == was) {
                *layout = is;
            }
        };
        for out in self.outputs.values_mut() {
            follow(out.selected_tags.bits(), &mut out.layout);
            for (tags, saved) in &mut out.per_tag_layout {
                follow(*tags, &mut saved.layout);
            }
        }
        self.relayout_all();
    }

    /// What the layout with this id says about itself; `None` if there is none.
    #[must_use]
    pub fn layout_info(&self, id: LayoutId) -> Option<&Info> {
        self.layouts.registry.info(id)
    }

    /// Whether tile `id` is the one its layout wants drawn above the other tiles of its output
    /// (the focused window in `monocle`).
    #[must_use]
    pub fn is_top_tile(&self, id: u64) -> bool {
        self.layouts.tops.values().any(|top| *top == id)
    }

    /// The layout the settings give a workspace showing `tag_mask`; says once in the log if the
    /// settings name one that does not exist.
    pub(super) fn starting_layout_for(&mut self, tag_mask: u16) -> LayoutId {
        let wanted = self.config.tiling.layout_for_tags(tag_mask);
        let known = starting_layout(&self.config.tiling, &self.layouts.registry, tag_mask);
        if known != wanted
            && self.layouts.registry.resolve(wanted.as_str()).is_none()
            && self.layouts.reported.insert(wanted)
        {
            warn!(layout = %wanted, "the settings name a layout that does not exist; using tile");
        }
        known
    }

    /// After the settings changed: workspaces for which they name another layout than `before`
    /// get it now. One where a key had chosen a layout keeps it if only the general default
    /// changed, but follows an entry of its own in `tag_layouts`.
    pub(super) fn follow_changed_layouts(&mut self, before: &TilingConfig) {
        let registry = &self.layouts.registry;
        let now = &self.config.tiling;
        let follow = |tags: u16, layout: &mut LayoutId| {
            let was = starting_layout(before, registry, tags);
            let is = starting_layout(now, registry, tags);
            let own = now.own_layout_for_tags(tags).is_some();
            if was != is && (own || *layout == was) {
                *layout = is;
            }
        };
        for out in self.outputs.values_mut() {
            follow(out.selected_tags.bits(), &mut out.layout);
            for (tags, saved) in &mut out.per_tag_layout {
                follow(*tags, &mut saved.layout);
            }
        }
    }

    /// What a layout has to know to place the tiles `ids` of `out`.
    fn ask_about(&self, out: &ManagedOutput, work_area: Rect, ids: &[u64]) -> Asked {
        let tiles = ids
            .iter()
            .map(|&id| (id, self.tile_limits(id)))
            .map(|(id, (least, most))| Tile {
                weight: self.tile_share(id),
                min: (least.0.max(LEAST_TILE.0), least.1.max(LEAST_TILE.1)),
                max: most,
                ..Tile::new(id)
            })
            .collect();
        let focused = self
            .focused_window
            .and_then(|focused| ids.iter().position(|id| *id == focused));
        let params = Params {
            master_share: out.mfact,
            master_count: out.nmaster,
            column_count: self.config.tiling.column_count,
            fill: match self.config.tiling.master_fill {
                MasterFill::Expand => Fill::Expand,
                MasterFill::Keep => Fill::Keep,
            },
            ..Params::default()
        };
        // Until a layout can hide the bar, one that wants the whole output gets the work area:
        // a window must not lie half under the bar.
        let covers = self
            .layout_info(out.layout)
            .is_some_and(|info| info.covers_output);
        Asked {
            work_area,
            output: if covers { work_area } else { out.geometry },
            tiles,
            focused,
            params,
            gaps: Gaps {
                inner: self.config.tiling.inner_gap_px,
                outer: self.config.tiling.outer_gap_px,
            },
        }
    }

    /// Keeps what a layout remembers of a workspace, and forgets what is about windows that are
    /// all gone.
    fn remember(&mut self, place: MemoryPlace, memory: Memory) {
        let windows = &self.windows;
        self.layouts.memory.insert(place, memory);
        let registry = &self.layouts.registry;
        self.layouts.memory.retain(|(_, _, layout), memory| {
            // One without windows, of a script, is about the workspace, for as long as there is
            // such a layout.
            (!memory.is_about(|_| true) && registry.info(*layout).is_some())
                || memory.is_about(|id| windows.contains_key(&id))
        });
    }

    /// Whether the layout that the workspace of window `id` has in view remembers where its
    /// windows were ([`Info::has_memory`]).
    pub(super) fn layout_remembers(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .and_then(|win| self.outputs.get(&win.output))
            .and_then(|out| self.layout_info(out.layout))
            .is_some_and(|info| info.has_memory)
    }

    /// The workspace window `id` is a tile of, if its layout remembers: what to ask the layout,
    /// what it remembers, and which tile the window is.
    fn remembered_for(&self, id: u64) -> Option<(MemoryPlace, Asked, Memory, usize)> {
        if !self.layout_remembers(id) {
            return None;
        }
        let out = self.outputs.get(&self.windows.get(&id)?.output)?;
        let ids: Vec<u64> = self
            .tiles_in_view(&out.name)
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        let at = ids.iter().position(|own| *own == id)?;
        let asked = self.ask_about(out, self.work_area_for(out.geometry, out.insets), &ids);
        let place = (out.name.clone(), out.selected_tags.bits(), out.layout);
        let memory = self.layouts.memory.get(&place).cloned().unwrap_or_default();
        Some((place, asked, memory, at))
    }

    /// Which of `edges` of tile `id` its layout can move. Keeps what the layout remembers now: a
    /// drag starts from there however often the pointer moves, so it ends where it began if the
    /// pointer does.
    pub(super) fn hold_borders(&mut self, id: u64, edges: Edges) -> Edges {
        let Some((place, asked, memory, at)) = self.remembered_for(id) else {
            return Edges::default();
        };
        let request = asked.request(&memory);
        let moves = |edges: Edges| {
            let registry = &self.layouts.registry;
            let change = registry.resize(place.2, &request, at, edges, (0, 0));
            edges != Edges::default() && change.is_some()
        };
        let sideways = moves(Edges {
            top: false,
            bottom: false,
            ..edges
        });
        let upright = moves(Edges {
            left: false,
            right: false,
            ..edges
        });
        let held = Edges {
            left: edges.left && sideways,
            right: edges.right && sideways,
            top: edges.top && upright,
            bottom: edges.bottom && upright,
        };
        self.layouts.held = memory;
        held
    }

    /// Moves the borders at `edges` of tile `id` by `by` pixels from where they were at
    /// [`Self::hold_borders`]. `true` if that changed anything.
    pub(super) fn pull_borders(&mut self, id: u64, edges: Edges, by: (i32, i32)) -> bool {
        let Some((place, asked, memory, at)) = self.remembered_for(id) else {
            return false;
        };
        let request = asked.request(&self.layouts.held);
        let change = self
            .layouts
            .registry
            .resize(place.2, &request, at, edges, by);
        self.apply_memory(place, &memory, change.and_then(|change| change.memory))
    }

    /// Gives the layout of window `id`'s workspace a command of its own. `None` if it
    /// leaves that command to the window manager, else whether anything changed.
    pub(super) fn tell_layout(&mut self, id: u64, text: &str) -> Option<bool> {
        let (place, asked, memory, _) = self.remembered_for(id)?;
        let request = asked.request(&memory);
        let change = self.layouts.registry.message(place.2, &request, text);
        let change = match change {
            Ok(Some(change)) => change,
            Ok(None) => return Some(false),
            Err(LayoutError::NotMine(_)) => return None,
            Err(error) => {
                warn!(layout = %place.2, %error, "a layout did not take a command");
                return Some(false);
            }
        };
        if let Some(order) = change.order {
            self.reorder(&order);
        }
        Some(self.apply_memory(place, &memory, change.memory))
    }

    /// [`Self::tell_layout`] for the focused window.
    pub(super) fn tell_layout_of_focused(&mut self, text: &str) -> bool {
        let focused = self.focused_window_id();
        focused
            .and_then(|id| self.tell_layout(id, text))
            .unwrap_or(false)
    }

    /// Whether the next window opens before or behind tile `id`, if the user has chosen that.
    pub(super) fn next_before(&self, id: u64) -> Option<bool> {
        let (place, _, memory, _) = self.remembered_for(id)?;
        self.layouts.registry.next_before(place.2, &memory)
    }

    /// The place the next window gets, if the user has chosen on which side of the focused tile
    /// it opens.
    #[must_use]
    pub fn chosen_place(&self) -> Option<Rect> {
        let (place, mut asked, memory, at) = self.remembered_for(self.focused_window_id()?)?;
        let registry = &self.layouts.registry;
        let before = registry.next_before(place.2, &memory)?;
        let slot = at.saturating_add(usize::from(!before));
        asked.tiles.insert(slot, Tile::new(u64::MAX));
        asked.focused = Some(slot);
        let arranged = registry.arrange(place.2, &asked.request(&memory));
        arranged.rects.get(slot).copied()
    }

    /// Puts the tiles `order` in this order. Windows of other workspaces stay where they are.
    pub(super) fn reorder(&mut self, order: &[u64]) {
        let tiles: BTreeSet<u64> = order.iter().copied().collect();
        let mut order = order.iter().copied();
        for own in &mut self.window_order {
            if tiles.contains(own) {
                *own = order.next().unwrap_or(*own);
            }
        }
    }

    /// Whether a tile dragged over tile `id` stays where it is until it is let go of, because the
    /// layout says where it lands.
    pub(crate) fn lands_on_release(&self, id: u64) -> bool {
        self.layout_remembers(id)
    }

    /// The tiles and the memory there would be if tile `id` were let go of at `to`.
    fn dropped(&self, id: u64, to: (f64, f64)) -> Option<(MemoryPlace, Asked, Memory)> {
        let (place, mut asked, memory, at) = self.remembered_for(id)?;
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        let to = (to.0.floor() as i32, to.1.floor() as i32);
        let request = asked.request(&memory);
        let change = self.layouts.registry.drop_at(place.2, &request, at, to)?;
        let (order, memory) = change.order.zip(change.memory)?;
        let focused = asked.focused.and_then(|at| asked.tiles.get(at));
        let focused = focused.map(|tile| tile.id);
        let rank = |tile: &Tile| order.iter().position(|id| *id == tile.id);
        asked.tiles.sort_by_key(rank);
        asked.focused = asked.tiles.iter().position(|tile| Some(tile.id) == focused);
        Some((place, asked, memory))
    }

    /// Where tile `id` lands if it is let go of at `to`, and the new places of the other tiles
    /// that change theirs. `None` if it stays, or if its layout leaves that to the host.
    pub(crate) fn landing_at(&self, id: u64, to: (f64, f64)) -> Option<(Rect, Vec<Rect>)> {
        let (place, asked, memory) = self.dropped(id, to)?;
        let arranged = self
            .layouts
            .registry
            .arrange(place.2, &asked.request(&memory));
        let places = || asked.tiles.iter().zip(&arranged.rects);
        let own = places().find(|(tile, _)| tile.id == id)?;
        let others = places()
            .filter(|(tile, rect)| tile.id != id && self.place_of(tile.id) != Some(**rect))
            .map(|(_, rect)| *rect);
        Some((*own.1, others.collect()))
    }

    /// Lets go of tile `id` at `to`, where [`Self::landing_at`] said it lands. `false` if it
    /// stays.
    pub(crate) fn land_at(&mut self, id: u64, to: (f64, f64)) -> bool {
        let Some((place, asked, memory)) = self.dropped(id, to) else {
            return false;
        };
        let order: Vec<u64> = asked.tiles.iter().map(|tile| tile.id).collect();
        self.reorder(&order);
        self.layouts.expected.remove(&place);
        self.remember(place, memory);
        self.relayout_all();
        true
    }

    fn apply_memory(&mut self, place: MemoryPlace, old: &Memory, new: Option<Memory>) -> bool {
        let Some(new) = new.filter(|new| new != old) else {
            return false;
        };
        self.layouts.expected.remove(&place);
        self.remember(place, new);
        self.relayout_all();
        true
    }

    /// Asks the layout of `out` where its tiles `ids` (in tiling order) go inside `work_area`,
    /// and remembers which of them is drawn on top. Empty for a layout that places nothing.
    pub(super) fn arrange_tiles(
        &mut self,
        out: &ManagedOutput,
        work_area: Rect,
        ids: &[u64],
    ) -> Vec<Rect> {
        let asked = self.ask_about(out, work_area, ids);
        let place = (out.name.clone(), out.selected_tags.bits(), out.layout);
        let (memory, from_before) = self.remembered_at(&place);
        let mut arranged = self
            .layouts
            .registry
            .arrange(out.layout, &asked.request(&memory));
        let new = arranged.memory.take();
        if let Some(memory) = new.or_else(|| from_before.then_some(memory)) {
            self.remember(place, memory);
        }
        if let Some(problem) = &arranged.problem
            && self.layouts.reported.insert(out.layout)
        {
            warn!(layout = %out.layout, %problem, "a layout could not be used; using tile");
        }
        match arranged.top.and_then(|top| ids.get(top)) {
            Some(top) => {
                self.layouts.tops.insert(out.name.clone(), *top);
            }
            None => {
                self.layouts.tops.remove(&out.name);
            }
        }
        self.layouts
            .places
            .retain(|id, _| self.windows.contains_key(id));
        self.layouts
            .places
            .extend(ids.iter().copied().zip(arranged.places));
        arranged.rects
    }

    /// The place the layout gave window `id`: its frame, or more if it cannot fill it.
    pub(super) fn place_of(&self, id: u64) -> Option<Rect> {
        let own = self.windows.get(&id)?.geometry;
        Some(self.layouts.places.get(&id).copied().unwrap_or(own))
    }

    /// Says how small and how large the frame of window `id` may be when it is tiled, `0` for
    /// any size. `true` if that moved a tile.
    pub fn set_frame_limits(&mut self, id: u64, least: (u32, u32), most: (u32, u32)) -> bool {
        let Some(win) = self.windows.get_mut(&id) else {
            return false;
        };
        if (win.least, win.most) == (least, most) {
            return false;
        }
        (win.least, win.most) = (least, most);
        let output = win.output.clone();
        let before = self.tiles_in_view(&output);
        self.relayout_all();
        self.tiles_in_view(&output) != before
    }

    /// Whether a layout on screen arranges by which window has the keyboard (`monocle` puts it
    /// on top), so a change of focus has to arrange again.
    pub(super) fn focus_moves_tiles(&self) -> bool {
        self.outputs.values().any(|out| {
            self.layout_info(out.layout)
                .is_some_and(|info| info.needs_focus)
        })
    }

    /// Moves the focused output's workspace to the next (`forward`) or previous layout of
    /// `tiling.layout_cycle` (all layouts if that is empty), wrapping round. From a layout that
    /// is not in the list it goes to the list's first or last. `false` if nothing changed.
    ///
    /// Layouts that would leave every window where it is are passed over: with two windows,
    /// `center`, `dwindle` and others look exactly like `tile`, and a key that seems to do
    /// nothing seems broken. (Awesome, Hyprland and dwm go to them all the same.) With fewer
    /// than two tiles all look alike, and none is passed over, so that a layout can be chosen
    /// before the windows open; nor is `floating`, which means something else in the same place, or
    /// a layout that remembers, which does from the next window on.
    pub fn step_layout(&mut self, forward: bool) -> bool {
        self.focused_output
            .clone()
            .is_some_and(|output| self.step_layout_on(&output, forward))
    }

    /// [`Self::step_layout`] for the workspace shown on `output`.
    pub fn step_layout_on(&mut self, output: &str, forward: bool) -> bool {
        let Some(current) = self.outputs.get(output).map(|out| out.layout) else {
            return false;
        };
        let registry = &self.layouts.registry;
        let cycle: Vec<LayoutId> = self
            .config
            .tiling
            .layout_cycle
            .iter()
            .filter_map(|id| registry.resolve(id.as_str()))
            .collect();
        let Some(first) = registry.step(current, &cycle, forward) else {
            return false;
        };
        let before = self.tiles_in_view(output);
        let choosy = before.len() > 1 && current != LayoutId::FLOATING;
        let mut tried = vec![current];
        let mut next = first;
        let steady = |layout| {
            let info = self.layouts.registry.info(layout);
            layout == LayoutId::FLOATING || info.is_some_and(|info| info.has_memory)
        };
        let never_passed: BTreeSet<LayoutId> = self
            .layouts
            .registry
            .ids()
            .filter(|id| steady(*id))
            .collect();
        while choosy && !tried.contains(&next) {
            self.set_layout_on(output, next);
            if never_passed.contains(&next) || self.tiles_in_view(output) != before {
                return true;
            }
            tried.push(next);
            let Some(after) = self.layouts.registry.step(next, &cycle, forward) else {
                break;
            };
            next = after;
        }
        self.set_layout_on(output, first);
        true
    }

    /// Does what the bar asks for. The layout may be written in any way
    /// [`Registry::resolve`] knows. `false` if nothing changed.
    pub fn change_layout(&mut self, request: &LayoutRequest) -> bool {
        let output = request.output.as_str();
        match request.change {
            LayoutChange::Set(wanted) => self
                .layouts
                .registry
                .resolve(wanted.as_str())
                .is_some_and(|layout| self.set_layout_on(output, layout)),
            LayoutChange::Next => self.step_layout_on(output, true),
            LayoutChange::Previous => self.step_layout_on(output, false),
            // The frontend opens it.
            LayoutChange::EditZones | LayoutChange::ShowKeys => false,
        }
    }

    /// Any tile in view on `output`.
    pub(super) fn a_tile_on(&self, output: &str) -> Option<u64> {
        self.tiles_in_view(output).first().map(|(id, ..)| *id)
    }

    /// The tiles in view on `output`: which, where, and whether drawn on top.
    fn tiles_in_view(&self, output: &str) -> Vec<(u64, Rect, bool)> {
        let Some(out) = self.outputs.get(output) else {
            return Vec::new();
        };
        self.window_order
            .iter()
            .filter_map(|id| self.windows.get(id).map(|window| (*id, window)))
            .filter(|(_, window)| {
                window.output == out.name
                    && !window.floating
                    && window.is_present()
                    && window.tags.intersects(out.selected_tags)
            })
            .map(|(id, window)| (id, window.windowed_geometry(), self.is_top_tile(id)))
            .collect()
    }

    /// Forgets what was kept for an output that is gone.
    pub(super) fn forget_output_layout(&mut self, output: &str) {
        self.layouts.tops.remove(output);
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ProtoError, TrellisConfig};

    use super::*;
    use crate::direction::Direction;
    use crate::rules::WindowKind;
    use crate::tags::TagMask;
    use crate::workspace::NewWindowSpec;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    fn core(text: &str) -> Result<CompositorCore, ProtoError> {
        let mut config = TrellisConfig::parse_and_validate(text)?;
        config.rules.clear();
        config.bar.enabled = false;
        let mut core = CompositorCore::new(config)?;
        core.connect_output("eDP-1", SCREEN);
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

    fn layout_of(core: &CompositorCore) -> LayoutId {
        core.primary_output_view().1
    }

    fn tag(n: u8) -> TagMask {
        TagMask::from_tag(n).unwrap_or(TagMask::TAG_ONE)
    }

    fn geometry(core: &CompositorCore, id: u64) -> Option<Rect> {
        let wm = core.export_wm_state();
        wm.windows.iter().find(|w| w.id == id).map(|w| w.geometry)
    }

    #[test]
    fn a_workspace_starts_in_the_layout_the_settings_give_its_tag() -> Result<(), ProtoError> {
        let mut core = core(
            "[tiling]\ndefault_layout = \"monocle\"\n[tiling.tag_layouts]\n1 = \"floating\"\n3 = \"tile\"\n",
        )?;
        assert_eq!(
            layout_of(&core),
            LayoutId::FLOATING,
            "the first output, tag 1"
        );
        core.view_tags(tag(2));
        assert_eq!(layout_of(&core), LayoutId::MONOCLE, "no entry: the default");
        core.view_tags(tag(3));
        assert_eq!(layout_of(&core), LayoutId::TILE);
        core.view_tags(TagMask::from_raw(0b110));
        assert_eq!(layout_of(&core), LayoutId::MONOCLE, "two tags: the default");

        // What the user chose on a workspace wins over the settings from then on.
        core.view_tags(tag(3));
        core.set_layout(LayoutId::FLOATING);
        core.view_tags(tag(2));
        core.view_tags(tag(3));
        assert_eq!(layout_of(&core), LayoutId::FLOATING);

        // New settings reach the workspaces where nothing was chosen.
        let mut config = core.config().clone();
        config.tiling.default_layout = LayoutId::TILE;
        core.apply_config(config)?;
        core.view_tags(tag(5));
        assert_eq!(layout_of(&core), LayoutId::TILE);
        core.view_tags(tag(2));
        assert_eq!(layout_of(&core), LayoutId::TILE, "visited, nothing chosen");
        Ok(())
    }

    #[test]
    fn a_request_changes_the_output_it_names_and_no_other() -> Result<(), ProtoError> {
        let mut core = core("")?;
        let right = Rect { x: 1920, ..SCREEN };
        core.connect_output("HDMI-A-1", right);
        let focused = core.focused_output.clone();
        assert_eq!(focused.as_deref(), Some("eDP-1"));
        let layouts = |core: &CompositorCore| -> Vec<(String, String)> {
            let outputs = core.export_wm_state().outputs.into_iter();
            outputs
                .map(|out| (out.name, out.layout.to_string()))
                .collect()
        };
        let both = |edp: &str, hdmi: &str| {
            vec![
                ("HDMI-A-1".to_owned(), hdmi.to_owned()),
                ("eDP-1".to_owned(), edp.to_owned()),
            ]
        };
        let mut ask = |change, output: &str| {
            let output = output.to_owned();
            let changed = core.change_layout(&LayoutRequest { change, output });
            (changed, layouts(&core))
        };
        let max = LayoutChange::Set(LayoutId::literal("max"));
        assert_eq!(ask(max, "HDMI-A-1"), (true, both("tile", "monocle")));
        assert_eq!(
            ask(LayoutChange::Previous, "eDP-1"),
            (true, both("floating", "monocle"))
        );
        assert_eq!(
            ask(LayoutChange::Next, "HDMI-A-1"),
            (true, both("floating", "fullscreen"))
        );
        let nonesuch = LayoutChange::Set(LayoutId::literal("nonesuch"));
        for (change, output) in [
            (max, "DP-9"),
            (LayoutChange::Next, "DP-9"),
            (nonesuch, "eDP-1"),
        ] {
            assert_eq!(ask(change, output), (false, both("floating", "fullscreen")));
        }
        assert_eq!(core.focused_output, focused);
        Ok(())
    }

    #[test]
    fn a_layout_that_does_not_exist_is_tile_everywhere() -> Result<(), ProtoError> {
        let mut core =
            core("[tiling]\ndefault_layout = \"nonesuch\"\n[tiling.tag_layouts]\n2 = \"max\"\n")?;
        assert_eq!(layout_of(&core), LayoutId::TILE, "from the settings");
        core.view_tags(tag(2));
        assert_eq!(
            layout_of(&core),
            LayoutId::MONOCLE,
            "another name of a layout"
        );

        let nonesuch = LayoutId::parse("nonesuch").unwrap_or_default();
        core.set_layout(nonesuch);
        assert_eq!(
            layout_of(&core),
            LayoutId::MONOCLE,
            "a key or request: refused"
        );

        // From a checkpoint written by a version that had it.
        let mut per_tag = BTreeMap::new();
        per_tag.insert(
            0b100_u16,
            crate::workspace::TagLayoutState {
                layout: nonesuch,
                mfact: 0.5,
                nmaster: 1,
            },
        );
        core.restore_output_view(tag(1), nonesuch, 0.5, 1, &per_tag);
        assert_eq!(layout_of(&core), LayoutId::TILE);
        core.view_tags(tag(3));
        assert_eq!(layout_of(&core), LayoutId::TILE);
        assert!(core.layout_info(nonesuch).is_none());
        assert!(core.layout_registry().contains(LayoutId::TILE));
        Ok(())
    }

    #[test]
    fn gaps_come_from_the_settings_and_tile_is_where_it_was() -> Result<(), ProtoError> {
        let mut core = core("[tiling]\ninner_gap_px = 8\nouter_gap_px = 10\nmfact = 0.5\n")?;
        let (a, b, c) = (
            open(&mut core, "a"),
            open(&mut core, "b"),
            open(&mut core, "c"),
        );
        // The work area is the screen. Before the layouts moved out: 946 wide each.
        let rect = |x, y, width, height| {
            Some(Rect {
                x,
                y,
                width,
                height,
            })
        };
        assert_eq!(geometry(&core, a), rect(10, 10, 946, 1060));
        assert_eq!(geometry(&core, b), rect(964, 10, 946, 526));
        assert_eq!(geometry(&core, c), rect(964, 544, 946, 526));
        assert_eq!(
            core.export_wm_state()
                .outputs
                .first()
                .map(|o| o.layout_symbol.clone()),
            Some("[]=".to_owned())
        );

        core.set_layout(LayoutId::MONOCLE);
        for id in [a, b, c] {
            assert_eq!(geometry(&core, id), rect(10, 10, 1900, 1060));
        }
        assert_eq!(
            core.export_wm_state()
                .outputs
                .first()
                .map(|o| o.layout_label().to_owned()),
            Some("[M]".to_owned())
        );
        Ok(())
    }

    #[test]
    fn monocle_draws_the_focused_tile_on_top_and_other_layouts_none() -> Result<(), ProtoError> {
        let mut core = core("")?;
        let (a, b) = (open(&mut core, "a"), open(&mut core, "b"));
        assert!(
            !core.is_top_tile(a) && !core.is_top_tile(b),
            "tile: no window on top"
        );

        core.set_layout(LayoutId::MONOCLE);
        assert!(core.is_top_tile(b), "the new window has the keyboard");
        assert!(!core.is_top_tile(a));
        core.focus_window(Some(a));
        assert!(core.is_top_tile(a), "the focus moved, so did the top");
        assert!(!core.is_top_tile(b));

        // A floating window with the keyboard leaves the tiles as they are.
        assert!(core.toggle_floating());
        assert!(!core.is_top_tile(a), "it floats: not a tile any more");
        core.focus_window(Some(b));
        assert!(core.is_top_tile(b));

        core.set_layout(LayoutId::TILE);
        assert!(!core.is_top_tile(a) && !core.is_top_tile(b));
        core.set_layout(LayoutId::MONOCLE);
        assert!(core.is_top_tile(b));
        core.disconnect_output("eDP-1");
        assert!(!core.is_top_tile(b), "its output is gone");
        Ok(())
    }

    #[test]
    fn a_changed_setting_counts_at_once_and_only_where_it_changed() -> Result<(), ProtoError> {
        let mut core = core("")?;
        core.set_layout(LayoutId::MONOCLE);
        core.view_tags(tag(2));
        core.set_layout(LayoutId::FLOATING);
        core.view_tags(tag(3));
        let mut config = core.config().clone();
        for (tag, layout) in [("2", "rows"), ("3", "fair")] {
            let id = LayoutId::parse(layout).unwrap_or(LayoutId::TILE);
            let _ = config.tiling.tag_layouts.insert(tag.to_owned(), id);
        }
        core.apply_config(config.clone())?;
        assert_eq!(layout_of(&core).as_str(), "fair", "the workspace in view");
        core.view_tags(tag(2));
        assert_eq!(layout_of(&core).as_str(), "rows", "one seen before");
        core.view_tags(tag(1));
        assert_eq!(layout_of(&core), LayoutId::MONOCLE, "not named: as it was");
        // Another general default does not touch what was chosen with a key.
        config.tiling.default_layout = LayoutId::FLOATING;
        core.apply_config(config.clone())?;
        assert_eq!(layout_of(&core), LayoutId::MONOCLE, "chosen with a key");
        // The same settings again change nothing.
        core.view_tags(tag(3));
        core.set_layout(LayoutId::TILE);
        core.apply_config(config)?;
        assert_eq!(layout_of(&core), LayoutId::TILE);
        Ok(())
    }

    #[test]
    fn the_keys_pass_over_layouts_that_would_change_nothing() -> Result<(), ProtoError> {
        let mut core =
            core("[tiling]\nlayout_cycle = [\"tile\", \"dwindle\", \"spiral\", \"rows\"]")?;
        // One window: all look alike, and every one can be chosen.
        let _ = open(&mut core, "one");
        assert!(core.step_layout(true));
        assert_eq!(layout_of(&core).as_str(), "dwindle");
        assert!(core.step_layout(false));
        // Two and three: dwindle and spiral are tile; both ways.
        for app in ["two", "three"] {
            let _ = open(&mut core, app);
            assert!(core.step_layout(true));
            assert_eq!(layout_of(&core).as_str(), "rows", "{app}");
            assert!(core.step_layout(true));
            assert_eq!(layout_of(&core), LayoutId::TILE, "{app}: wraps");
            assert!(core.step_layout(false));
            assert_eq!(layout_of(&core).as_str(), "rows", "{app}: back");
            assert!(core.step_layout(true));
        }
        // Four: dwindle looks different now.
        let _ = open(&mut core, "four");
        assert!(core.step_layout(true));
        assert_eq!(layout_of(&core).as_str(), "dwindle");
        Ok(())
    }

    #[test]
    fn the_next_window_opens_where_the_outline_is() -> Result<(), ProtoError> {
        use crate::window_keys::WindowAction as W;
        for more in ["", "new_window = \"master\""] {
            let mut core = core(&format!("[tiling]\n{more}"))?;
            let next = |core: &mut CompositorCore, side| {
                let _ = core.execute_window_action(W::NextOn(side));
                core.chosen_place()
            };
            let one = open(&mut core, "one");
            assert_eq!(next(&mut core, Direction::Left), None, "only in a tree");
            core.set_layout(LayoutId::literal("tree"));
            let two = open(&mut core, "two");
            core.focus_window(Some(one));
            assert!(core.toggle_group(), "one waits for tabs");
            for side in [Direction::Up, Direction::Left, Direction::Down] {
                let others = [one, two].map(|id| geometry(&core, id));
                let place = next(&mut core, side);
                assert!(place.is_some(), "{side:?}");
                let now = [one, two].map(|id| geometry(&core, id));
                assert_eq!(now, others, "nothing moves before");
                let new = open(&mut core, "new");
                let _ = core.join_opener(new, Some(one));
                assert_eq!(geometry(&core, new), place, "{side:?} {more}");
                assert_eq!(core.chosen_place(), None, "for one window");
                core.unmap_window(new);
                core.focus_window(Some(one));
            }
            assert!(next(&mut core, Direction::Right).is_some());
            assert_eq!(next(&mut core, Direction::Right), None, "taken back");
        }
        Ok(())
    }

    #[test]
    fn a_tile_and_its_neighbour_turn_and_other_layouts_do_not() -> Result<(), ProtoError> {
        let turn = crate::window_keys::WindowAction::Turn;
        let mut core = core("[tiling]\ninner_gap_px = 0\nouter_gap_px = 0\nmfact = 0.5")?;
        let ids = [open(&mut core, "one"), open(&mut core, "two")];
        let all = |core: &CompositorCore| ids.map(|id| geometry(core, id));
        let side_by_side = all(&core);
        let _ = core.execute_window_action(turn);
        assert_eq!(all(&core), side_by_side);
        core.set_layout(LayoutId::literal("tree"));
        let mut seen = vec![all(&core)];
        for _ in 0..4 {
            let _ = core.execute_window_action(turn);
            seen.push(all(&core));
        }
        let [first, second] = side_by_side;
        assert_eq!(seen.get(2), Some(&[second, first]), "half a turn");
        assert_eq!(seen.first(), seen.last());
        assert_ne!(seen.first(), seen.get(1));
        Ok(())
    }

    #[test]
    fn the_tree_keeps_its_shape_and_halves_the_window_in_use() -> Result<(), ProtoError> {
        let mut core = core("[tiling]\ninner_gap_px = 0\nouter_gap_px = 0\nmfact = 0.5")?;
        let layout = LayoutId::literal("tree");
        core.set_layout(layout);
        let one = open(&mut core, "one");
        let two = open(&mut core, "two");
        let right = geometry(&core, two);
        core.focus_window(Some(one));
        let three = open(&mut core, "three");
        assert_eq!(geometry(&core, two), right, "only the one in use gave room");
        let all = |core: &CompositorCore| [one, two, three].map(|id| geometry(core, id));
        let shape = all(&core);
        assert_eq!(
            shape.map(|rect| rect.map(|rect| (rect.width, rect.height))),
            [Some((960, 540)), Some((960, 1080)), Some((960, 540))]
        );

        // Another layout and another workspace in between, and a window that closes there.
        core.set_layout(LayoutId::TILE);
        assert_ne!(all(&core), shape);
        core.view_tags(tag(2));
        let _ = open(&mut core, "elsewhere");
        core.view_tags(tag(1));
        core.set_layout(layout);
        assert_eq!(all(&core), shape);

        // The first place is traded for, nobody else moves.
        core.focus_window(Some(two));
        assert!(core.promote_focused());
        let [first, second, third] = all(&core);
        assert_eq!([second, first, third], shape);
        core.focus_window(Some(one));
        assert!(core.promote_focused(), "and back");
        assert_eq!(all(&core), shape);

        // Keys: the border goes the way the arrow points, from either side of it.
        core.focus_window(Some(one));
        let width = |core: &CompositorCore, id| geometry(core, id).map(|rect| rect.width);
        let key = |core: &mut CompositorCore, dir| core.resize_focused(dir);
        let before = width(&core, one);
        assert!(key(&mut core, Direction::Right));
        assert!(width(&core, one) > before);
        assert!(key(&mut core, Direction::Left));
        assert_eq!(width(&core, one), before);
        core.adjust_mfact(0.1);
        assert!(width(&core, one) > before || width(&core, two) > before);
        assert!(core.even_out());
        assert!(!core.even_out());

        // The mouse: there and back is as before.
        let start = all(&core);
        let grip = core.grip_tile(one, trellis_pointer::Edges::BOTTOM_RIGHT, (900.0, 500.0));
        let Some(grip) = grip else {
            return Err(ProtoError::Validation {
                field: "test".to_owned(),
                reason: "nothing to hold".to_owned(),
            });
        };
        assert_eq!(grip.moves(), (true, true));
        assert!(core.pull_grip(&grip, (700.0, 400.0)));
        assert!(core.pull_grip(&grip, (-9000.0, 400.0)));
        assert!(core.pull_grip(&grip, (900.0, 500.0)));
        assert_eq!(all(&core), start);

        // Nothing is kept about windows that are gone.
        for id in [one, two, three] {
            core.unmap_window(id);
        }
        core.view_tags(tag(2));
        core.relayout_all();
        assert!(core.layouts.memory.len() <= 1, "{:?}", core.layouts.memory);
        Ok(())
    }

    #[test]
    fn a_layout_that_remembers_is_offered_although_it_looks_alike() -> Result<(), ProtoError> {
        let mut core = core("[tiling]\nlayout_cycle = [\"tile\", \"dwindle\", \"tree\"]")?;
        let _ = (open(&mut core, "one"), open(&mut core, "two"));
        assert!(core.step_layout(true));
        assert_eq!(layout_of(&core).as_str(), "tree");
        Ok(())
    }

    #[test]
    fn floating_is_never_passed_over_and_a_list_of_lookalikes_still_steps() -> Result<(), ProtoError>
    {
        let mut floats = core("[tiling]\nlayout_cycle = [\"tile\", \"floating\"]")?;
        let mut alike = core("[tiling]\nlayout_cycle = [\"tile\", \"dwindle\", \"spiral\"]")?;
        for core in [&mut floats, &mut alike] {
            let _ = open(core, "one");
            let _ = open(core, "two");
            assert!(core.step_layout(true));
        }
        assert_eq!(layout_of(&floats), LayoutId::FLOATING);
        assert!(floats.step_layout(true));
        assert_eq!(layout_of(&floats), LayoutId::TILE);
        assert_eq!(layout_of(&alike).as_str(), "dwindle");
        Ok(())
    }

    #[test]
    fn tiles_swap_in_every_layout_that_shows_them_side_by_side() -> Result<(), ProtoError> {
        let mut core = core("")?;
        let (one, other) = (open(&mut core, "one"), open(&mut core, "other"));
        for name in ["fair", "spiral", "corner_se", "columns", "magnifier"] {
            core.set_layout(LayoutId::literal(name));
            let before = (geometry(&core, one), geometry(&core, other));
            assert!(core.swap_tiles(one, other), "{name}");
            let after = (geometry(&core, other), geometry(&core, one));
            if name != "magnifier" {
                assert_eq!(before, after, "{name}: the windows changed places");
            }
        }
        for name in ["monocle", "fullscreen", "floating"] {
            core.set_layout(LayoutId::literal(name));
            assert!(!core.swap_tiles(one, other), "{name}");
        }
        Ok(())
    }

    #[test]
    fn columns_fill_and_no_master_reach_the_layout() -> Result<(), ProtoError> {
        let mut core = core(
            "[tiling]\nmaster_fill = \"keep\"\ncolumn_count = 2\ninner_gap_px = 0\nouter_gap_px = 0\n",
        )?;
        let one = open(&mut core, "one");
        let alone = geometry(&core, one).ok_or_else(|| ProtoError::Validation {
            field: "test".to_owned(),
            reason: "no geometry".to_owned(),
        })?;
        assert!(
            alone.x > 300 && alone.width < 1200,
            "kept its width: {alone:?}"
        );
        let (two, three) = (open(&mut core, "two"), open(&mut core, "three"));
        // The newest window is the master; the two others stand in two columns.
        let ys: Vec<Option<i32>> = [one, two, three]
            .iter()
            .map(|id| geometry(&core, *id).map(|rect| rect.y))
            .collect();
        assert_eq!(ys, [Some(0), Some(0), Some(0)]);

        for out in core.outputs.values_mut() {
            out.nmaster = 0;
        }
        core.relayout_all();
        let widths: Vec<Option<u32>> = [one, two, three]
            .iter()
            .map(|id| geometry(&core, *id).map(|rect| rect.width))
            .collect();
        // Three windows in two columns of the whole width.
        assert!(
            widths.iter().all(|w| w.is_some_and(|w| w >= 950)),
            "{widths:?}"
        );

        // The layout that wants the whole output stays under the bar for now.
        core.set_layout(LayoutId::literal("fullscreen"));
        assert_eq!(
            geometry(&core, one),
            Some(SCREEN),
            "no bar here: the screen"
        );
        Ok(())
    }
}
