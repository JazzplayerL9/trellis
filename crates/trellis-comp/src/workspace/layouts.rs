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
use trellis_layout::{Fill, Gaps, Info, Memory, Params, Registry, Request, Tile};
use trellis_proto::config::{MasterFill, TilingConfig};
use trellis_proto::layout_request::{LayoutChange, LayoutRequest};
use trellis_proto::{LayoutId, Rect};

use super::{CompositorCore, ManagedOutput};

/// What is left of a tile beside a window that needs much room (sway's least sizes).
const LEAST_TILE: (u32, u32) = (75, 50);

/// What the core keeps about layouts.
#[derive(Debug, Clone)]
pub(super) struct LayoutHost {
    /// The layouts on offer.
    pub(super) registry: Registry,
    /// Per output, the tile its layout wants drawn above the other tiles.
    tops: BTreeMap<String, u64>,
    /// The place of each tile; see [`CompositorCore::place_of`].
    places: BTreeMap<u64, Rect>,
    /// Layout names already complained about, so the log has each once.
    reported: BTreeSet<LayoutId>,
}

impl Default for LayoutHost {
    fn default() -> Self {
        Self {
            registry: Registry::builtin(),
            tops: BTreeMap::new(),
            places: BTreeMap::new(),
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

    /// Asks the layout of `out` where its tiles `ids` (in tiling order) go inside `work_area`,
    /// and remembers which of them is drawn on top. Empty for a layout that places nothing.
    pub(super) fn arrange_tiles(
        &mut self,
        out: &ManagedOutput,
        work_area: Rect,
        ids: &[u64],
    ) -> Vec<Rect> {
        let tiles: Vec<Tile> = ids
            .iter()
            .map(|&id| Tile {
                weight: self.tile_share(id),
                min: self.windows.get(&id).map_or(LEAST_TILE, |win| {
                    (win.least.0.max(LEAST_TILE.0), win.least.1.max(LEAST_TILE.1))
                }),
                max: self.windows.get(&id).map_or((0, 0), |win| win.most),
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
        let output = if covers { work_area } else { out.geometry };
        let arranged = self.layouts.registry.arrange(
            out.layout,
            &Request {
                work_area,
                output,
                tiles: &tiles,
                focused,
                params: &params,
                memory: &Memory::default(),
                gaps: Gaps {
                    inner: self.config.tiling.inner_gap_px,
                    outer: self.config.tiling.outer_gap_px,
                },
            },
        );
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
    /// before the windows open; nor is `floating`, which means something else in the same place.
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
        while choosy && !tried.contains(&next) {
            self.set_layout_on(output, next);
            if next == LayoutId::FLOATING || self.tiles_in_view(output) != before {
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
        }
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
                    && window.swallowed_by.is_none()
                    && !window.is_scratchpad_hidden()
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
