//! Window operations addressed by window id instead of "the focused window", used by the AI's
//! desktop actions ([`crate::ai_actions`]).
//!
//! The keyboard actions in the parent module act on whatever has focus. A program that read
//! the window list a moment ago cannot rely on that, so these take ids, and each one leaves
//! the same invariants behind: focus rests on a visible window or on none, and the layout is
//! solved again. Windows left out of [`CompositorCore::export_wm_state`] (swallowed terminals,
//! hidden scratchpads) count as unknown.

use trellis_proto::ai_actions::WindowMove;
use trellis_proto::{Rect, WindowSummary};

use super::{CompositorCore, ManagedWindow, TagLayoutState};
use crate::tags::TagMask;

/// Where a window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPlacement {
    /// Its tags.
    pub tags: TagMask,
    /// Floating by its own choice; the floating layout does not count, see
    /// [`CompositorCore::floats`].
    pub floating: bool,
    /// Its geometry; for a fullscreen window the one it goes back to.
    pub geometry: Rect,
    /// 1-based place among the tiled windows sharing its tags, and how many there are;
    /// `None` while it is floating. A fullscreen window keeps its place.
    pub position: Option<(u16, u16)>,
}

/// Where one window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSpot {
    pub id: u64,
    pub geometry: Rect,
    pub tag_mask: u16,
    pub floating: bool,
    pub fullscreen: bool,
}

impl From<&WindowSummary> for WindowSpot {
    fn from(window: &WindowSummary) -> Self {
        Self {
            id: window.id,
            geometry: window.geometry,
            tag_mask: window.tag_mask,
            floating: window.floating,
            fullscreen: window.fullscreen,
        }
    }
}

impl CompositorCore {
    /// Whether window `id` is on a tag its output is showing (not swallowed, and not a hidden
    /// scratchpad). Another window may still cover it.
    #[must_use]
    pub fn is_on_display(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|win| self.is_window_visible_on(id, &win.output))
    }

    /// Whether window `id` exists.
    #[must_use]
    pub fn has_window(&self, id: u64) -> bool {
        self.windows.contains_key(&id)
    }

    fn addressable(&self, id: u64) -> Option<&ManagedWindow> {
        self.windows
            .get(&id)
            .filter(|w| w.swallowed_by.is_none() && !w.is_scratchpad_hidden())
    }

    /// Windows in the order they last had the focus, the latest at the end.
    pub(crate) fn windows_by_use(&self) -> &[u64] {
        &self.focus_history
    }

    /// The windows [`Self::export_wm_state`] lists, and those behind a tab, in tiling order.
    #[must_use]
    pub fn windows_with_tabs(&self) -> Vec<u64> {
        let all = self.window_order.iter().copied();
        all.filter(|&id| self.addressable(id).is_some()).collect()
    }

    /// Where the windows are that [`Self::export_wm_state`] lists, in the same order. Nothing is
    /// copied: it is asked for with every movement of the pointer.
    pub(crate) fn spots(&self) -> impl Iterator<Item = WindowSpot> + '_ {
        let order = self.window_order.iter();
        order.filter_map(|&id| self.spot(id))
    }

    /// The same for window `id`; `None` if it is not listed.
    pub(crate) fn spot(&self, id: u64) -> Option<WindowSpot> {
        let win = self.windows.get(&id).filter(|win| win.is_present())?;
        Some(WindowSpot {
            id,
            geometry: win.geometry,
            tag_mask: win.tags.bits(),
            floating: self.is_floating(win),
            fullscreen: win.is_fullscreen(),
        })
    }

    /// The workspaces whose windows are on view; none while the desktop is shown.
    pub(crate) fn shown_tags(&self) -> u16 {
        self.outputs.values().next().map_or(1, |out| {
            if out.desktop.is_some_and(|view| view.step().hides_windows()) {
                0
            } else {
                out.selected_tags.bits()
            }
        })
    }

    /// The focused window, if any.
    #[must_use]
    pub const fn focused_window_id(&self) -> Option<u64> {
        self.focused_window
    }

    /// Where window `id` is, or `None` if there is no such window.
    #[must_use]
    pub fn window_placement(&self, id: u64) -> Option<WindowPlacement> {
        let win = self.addressable(id)?;
        let peers = self.tiled_peers(id);
        let position = peers.iter().position(|&peer| peer == id).and_then(|at| {
            Some((
                u16::try_from(at.saturating_add(1)).ok()?,
                u16::try_from(peers.len()).ok()?,
            ))
        });
        Some(WindowPlacement {
            tags: win.tags,
            floating: win.floating,
            geometry: win.windowed_geometry(),
            position,
        })
    }

    /// The tiled windows on `id`'s output sharing a tag with it, in tiling order; includes
    /// `id` itself when it is tiled.
    pub(super) fn tiled_peers(&self, id: u64) -> Vec<u64> {
        let Some(win) = self.windows.get(&id) else {
            return Vec::new();
        };
        self.window_order
            .iter()
            .copied()
            .filter(|&other| {
                self.addressable(other).is_some_and(|w| {
                    w.output == win.output
                        && w.is_present()
                        && !w.floating
                        && w.tags.intersects(win.tags)
                })
            })
            .collect()
    }

    /// The tiled window that comes first where `id` is, not counting `id`.
    pub(super) fn first_tiled_peer(&self, id: u64) -> Option<u64> {
        self.tiled_peers(id).into_iter().find(|&peer| peer != id)
    }

    /// The name and viewed tags of `output`, or of the focused output for `None`.
    #[must_use]
    pub fn output_view(&self, output: Option<&str>) -> Option<(String, TagMask)> {
        let name = output.or(self.focused_output.as_deref())?;
        self.outputs
            .get(name)
            .map(|o| (o.name.clone(), o.selected_tags))
    }

    /// The output window `id` is on and the tags viewed there.
    #[must_use]
    pub fn window_output_view(&self, id: u64) -> Option<(String, TagMask)> {
        let win = self.addressable(id)?;
        self.output_view(Some(&win.output))
    }

    /// Focuses `output` and views `tags` on it. `false` if there is no such output or `tags`
    /// is empty.
    pub fn view_tags_on(&mut self, output: &str, tags: TagMask) -> bool {
        if tags.is_empty() || !self.outputs.contains_key(output) {
            return false;
        }
        self.focused_output = Some(output.to_owned());
        self.view_tags(tags);
        true
    }

    /// Focuses window `id`, first viewing its lowest tag if none of its tags is on screen.
    /// `false` if there is no such window.
    pub fn show_and_focus_window(&mut self, id: u64) -> bool {
        let Some(win) = self.addressable(id) else {
            return false;
        };
        let (output, tags) = (win.output.clone(), win.tags);
        // Its tag may be in view behind a shown desktop: then that is all there is to end.
        let _ = self.leave_show_desktop(&output);
        if !self.is_window_visible_on(id, &output) {
            let lowest = TagMask::from_raw(1_u16 << tags.bits().trailing_zeros().min(8));
            if !self.view_tags_on(&output, lowest) {
                return false;
            }
        }
        self.focus_window(Some(id));
        let _ = self.raise_window(id);
        true
    }

    /// Applies `to` to its window (see [`WindowMove`]). A tiled window made floating without
    /// a geometry goes where it floated last, or to the middle at up to two thirds of the work
    /// area. Returns `false`, changing nothing, if there is no such window.
    ///
    /// A position only means something for a tiled window; it is ignored for others.
    pub fn place_window(&mut self, to: &WindowMove) -> bool {
        let id = to.window_id;
        let Some(output) = self.addressable(id).map(|w| w.output.clone()) else {
            return false;
        };
        if self.is_behind_tab(id) {
            // It is moved, not the group it waits in.
            let _ = self.take_out(id, true);
        }
        if let Some(floating) = to.floating {
            self.set_own_floating(id, floating);
        }
        if let Some(tags) = to.tag_mask.map(TagMask::from_raw).filter(|t| !t.is_empty())
            && let Some(win) = self.windows.get_mut(&id)
        {
            win.tags = tags;
            // Viewing the tag later should show the window that was just put there.
            if let Some(out) = self.outputs.get_mut(&output)
                && !tags.intersects(out.selected_tags)
            {
                out.last_focused_by_tag.insert(tags.bits(), id);
            }
        }
        if let Some(geometry) = to.geometry {
            let _ = self.set_floating_geometry(id, geometry);
        }
        if let Some(position) = to.position {
            self.reorder_tiled(id, position);
        }
        self.ensure_focus_visible();
        if self.focused_window.is_none() && self.is_window_visible_on(id, &output) {
            self.focus_window(Some(id));
        }
        self.relayout_all();
        true
    }

    /// Moves tiled window `id` to 1-based `position` among its peers (past the end: last).
    fn reorder_tiled(&mut self, id: u64, position: u16) {
        let mut peers = self.tiled_peers(id);
        if !peers.contains(&id) {
            return;
        }
        peers.retain(|&peer| peer != id);
        let index = usize::from(position.max(1)).saturating_sub(1);
        let before = peers.get(index).copied();
        let after = peers.last().copied();
        self.window_order.retain(|&w| w != id);
        let slot = before
            .and_then(|peer| self.window_order.iter().position(|&w| w == peer))
            .or_else(|| {
                let peer = after?;
                let at = self.window_order.iter().position(|&w| w == peer)?;
                Some(at.saturating_add(1))
            })
            .unwrap_or(self.window_order.len());
        self.window_order
            .insert(slot.min(self.window_order.len()), id);
    }

    /// The tiling parameters of `tags` on `output` (the defaults if never changed there), or
    /// `None` if there is no such output.
    #[must_use]
    pub fn tag_arrangement(&self, output: &str, tags: TagMask) -> Option<TagLayoutState> {
        let out = self.outputs.get(output)?;
        if out.selected_tags == tags {
            return Some(TagLayoutState {
                layout: out.layout,
                mfact: out.mfact,
                nmaster: out.nmaster,
            });
        }
        Some(
            out.per_tag_layout
                .get(&tags.bits())
                .copied()
                .unwrap_or(TagLayoutState {
                    layout: trellis_proto::LayoutId::TILE,
                    mfact: self.config.tiling.mfact,
                    nmaster: self.config.tiling.nmaster,
                }),
        )
    }

    /// Sets the master area of `tags` on `output`, whether or not it is being viewed. Values
    /// are clamped like the keyboard's. `false` if there is no such output.
    pub fn arrange_tags(
        &mut self,
        output: &str,
        tags: TagMask,
        master_pct: Option<u8>,
        master_count: Option<u8>,
    ) -> bool {
        let Some(mut state) = self.tag_arrangement(output, tags) else {
            return false;
        };
        if let Some(pct) = master_pct {
            state.mfact = (f32::from(pct) / 100.0).clamp(0.1, 0.9);
        }
        if let Some(count) = master_count {
            state.nmaster = count.clamp(1, 16);
        }
        if let Some(out) = self.outputs.get_mut(output) {
            out.per_tag_layout.insert(tags.bits(), state);
            if out.selected_tags == tags {
                out.mfact = state.mfact;
                out.nmaster = state.nmaster;
            }
        }
        self.relayout_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ProtoError, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::workspace::NewWindowSpec;

    fn core_with(windows: usize) -> Result<(CompositorCore, Vec<u64>), ProtoError> {
        let mut core = CompositorCore::new(TrellisConfig::default())?;
        core.connect_output(
            "eDP-1",
            Rect {
                x: 0,
                y: 0,
                width: 1200,
                height: 900,
            },
        );
        let ids = (0..windows)
            .map(|n| {
                core.map_window(NewWindowSpec {
                    app_id: format!("app{n}"),
                    title: String::new(),
                    initial_size: (400, 300),
                    kind: WindowKind::Normal,
                    parent_terminal_id: None,
                })
            })
            .collect();
        Ok((core, ids))
    }

    fn position(core: &CompositorCore, id: u64) -> Option<(u16, u16)> {
        core.window_placement(id).and_then(|p| p.position)
    }

    #[test]
    fn the_short_list_says_the_same_as_the_full_one() -> Result<(), ProtoError> {
        let same = |core: &CompositorCore| {
            let wm = core.export_wm_state();
            let full: Vec<WindowSpot> = wm.windows.iter().map(WindowSpot::from).collect();
            assert_eq!(core.spots().collect::<Vec<_>>(), full);
            let tags = wm
                .outputs
                .first()
                .map(trellis_proto::OutputState::window_tags);
            assert_eq!(core.shown_tags(), tags.unwrap_or(1));
            full.len()
        };
        let (mut core, ids) = core_with(4)?;
        assert_eq!(same(&core), 4);
        let second = TagMask::from_tag(2).unwrap_or(TagMask::TAG_ONE);
        core.toggle_floating();
        core.view_tags(second);
        assert_eq!(same(&core), 4);
        core.view_tags(TagMask::TAG_ONE);
        assert!(core.step_show_desktop().is_some());
        assert_eq!((same(&core), core.shown_tags()), (4, 0));
        let _ = core.step_show_desktop();
        let _ = core.step_show_desktop();
        // One waits behind the other's tab.
        core.toggle_group();
        let _ = core.map_window(NewWindowSpec {
            app_id: "tab".to_owned(),
            title: String::new(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        let _ = same(&core);
        assert_eq!(core.spot(u64::MAX), None);
        for id in ids {
            core.unmap_window(id);
            let _ = same(&core);
        }
        Ok(())
    }

    #[test]
    fn positions_are_one_based_and_saturate() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(4)?;
        let [a, b, c, d] = ids.as_slice() else {
            return Ok(());
        };
        let place = |core: &mut CompositorCore, id: u64, at: u16| {
            core.place_window(&WindowMove {
                window_id: id,
                position: Some(at),
                ..WindowMove::default()
            })
        };
        assert_eq!(position(&core, *c), Some((3, 4)));
        assert!(place(&mut core, *c, 1));
        assert_eq!(core.window_order, [*c, *a, *b, *d]);
        assert!(place(&mut core, *c, 2));
        assert_eq!(core.window_order, [*a, *c, *b, *d]);
        assert!(place(&mut core, *a, u16::MAX));
        assert_eq!(core.window_order, [*c, *b, *d, *a]);
        assert_eq!(position(&core, *a), Some((4, 4)));
        // Windows on other tags neither count nor move.
        assert!(core.place_window(&WindowMove {
            window_id: *b,
            tag_mask: Some(0b10),
            ..WindowMove::default()
        }));
        assert_eq!(position(&core, *b), Some((1, 1)));
        assert_eq!(position(&core, *d), Some((2, 3)));
        assert!(place(&mut core, *a, 2));
        assert_eq!(position(&core, *a), Some((2, 3)));
        assert_eq!(position(&core, *d), Some((3, 3)));
        assert!(!place(&mut core, 999, 1));
        Ok(())
    }

    #[test]
    fn moving_the_focused_window_away_leaves_focus_visible() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let [a, b] = ids.as_slice() else {
            return Ok(());
        };
        assert_eq!(core.focused_window_id(), Some(*b));
        assert!(core.place_window(&WindowMove {
            window_id: *b,
            tag_mask: Some(0b100),
            ..WindowMove::default()
        }));
        assert_eq!(core.focused_window_id(), Some(*a));
        // The last window here gets the whole width back.
        assert_eq!(
            core.window_placement(*a).map(|p| p.position),
            Some(Some((1, 1)))
        );
        assert!(core.show_and_focus_window(*b));
        assert_eq!(core.focused_window_id(), Some(*b));
        assert_eq!(
            core.output_view(None).map(|(_, t)| t.bits()),
            Some(0b100),
            "focusing shows the window's tag"
        );
        assert!(!core.show_and_focus_window(999));
        Ok(())
    }

    #[test]
    fn floating_centers_a_window_and_tiling_takes_it_back() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(1)?;
        let id = ids.first().copied().unwrap_or_default();
        let set = |core: &mut CompositorCore, floating, geometry| {
            core.place_window(&WindowMove {
                window_id: id,
                floating: Some(floating),
                geometry,
                ..WindowMove::default()
            })
        };
        assert!(set(&mut core, true, None));
        let floated = core.window_placement(id).map(|p| (p.floating, p.position));
        assert_eq!(floated, Some((true, None)));
        let g = core
            .window_placement(id)
            .map(|p| p.geometry)
            .unwrap_or_default();
        assert_eq!(g.width, 800);
        assert_eq!(g.x, 200);
        // A hostile geometry stays reachable on the output.
        let far = Rect {
            x: i32::MAX,
            y: i32::MIN,
            width: u32::MAX,
            height: 0,
        };
        assert!(set(&mut core, true, Some(far)));
        let g = core
            .window_placement(id)
            .map(|p| p.geometry)
            .unwrap_or_default();
        assert!(g.x < 1200 && g.height >= 1, "{g:?}");
        assert!(set(&mut core, false, None));
        assert_eq!(position(&core, id), Some((1, 1)));
        Ok(())
    }

    #[test]
    fn arranging_reaches_tags_that_are_not_viewed() -> Result<(), ProtoError> {
        let (mut core, _) = core_with(2)?;
        let two = TagMask::from_raw(0b10);
        let before = core.tag_arrangement("eDP-1", TagMask::TAG_ONE);
        assert!(core.arrange_tags("eDP-1", two, Some(70), Some(3)));
        assert_eq!(core.tag_arrangement("eDP-1", TagMask::TAG_ONE), before);
        assert!(core.view_tags_on("eDP-1", two));
        let now = core.tag_arrangement("eDP-1", two);
        assert_eq!(now.map(|s| s.nmaster), Some(3));
        assert!(now.is_some_and(|s| (s.mfact - 0.7).abs() < 0.001));
        assert!(!core.arrange_tags("HDMI-9", two, Some(50), None));
        assert!(!core.view_tags_on("HDMI-9", two));
        assert!(!core.view_tags_on("eDP-1", TagMask::from_raw(0)));
        Ok(())
    }
}
