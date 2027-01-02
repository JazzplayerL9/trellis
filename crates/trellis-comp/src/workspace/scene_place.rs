//! The windows of a scene ([`trellis_proto::scene`]) in the tiling order.
//!
//! A scene names the program that has the master area of a workspace. Windows that open there
//! later go behind it, also where `[tiling] new_window` puts them in front of all others. That
//! lasts while the window is the master: once the user moves another one there, it is over, until
//! the user puts it back.

use trellis_proto::LayoutId;
use trellis_proto::ai_actions::WindowMove;
use trellis_proto::window_place::TileSlot;

use super::CompositorCore;
use crate::tags::TagMask;

impl CompositorCore {
    /// Puts window `id` on `tags`, without the focus unless nothing has it there: as the master
    /// if `master`, or else behind the others. A master comes behind `earlier`, the windows its
    /// program opened before it: a splash screen makes room when it closes.
    pub fn settle_in_scene(
        &mut self,
        id: u64,
        tags: TagMask,
        master: bool,
        earlier: &[u64],
    ) -> bool {
        let before = earlier
            .iter()
            .filter(|&&other| other != id)
            .filter_map(|&other| self.window_placement(other))
            .filter(|place| place.tags.intersects(tags))
            .filter_map(|place| Some(place.position?.0))
            .max()
            .unwrap_or(0);
        if self.windows.get(&id).is_some_and(|win| win.tags != tags) {
            // The scene means this window, not the tabs it happens to be with.
            let _ = self.take_out(id, true);
            let _ = self.leave_group(id);
        }
        let to = WindowMove {
            window_id: id,
            tag_mask: Some(tags.bits()),
            position: Some(if master {
                before.saturating_add(1)
            } else {
                u16::MAX
            }),
            ..WindowMove::default()
        };
        if !self.place_window(&to) {
            return false;
        }
        self.keep_as_master(id, master);
        true
    }

    /// Whether window `id` keeps the master area once it has it.
    pub fn keep_as_master(&mut self, id: u64, keep: bool) {
        if let Some(win) = self.windows.get_mut(&id) {
            win.slot = keep.then_some(TileSlot::Master);
        }
    }

    /// The first place in the tiling order for the new window `id` that leaves a scene's master
    /// where it is.
    pub(super) fn slot_behind_scene_master(&self, id: u64) -> usize {
        self.first_tiled_peer(id)
            .filter(|first| {
                self.windows
                    .get(first)
                    .is_some_and(|win| win.slot == Some(TileSlot::Master))
            })
            .and_then(|first| self.window_order.iter().position(|&w| w == first))
            .map_or(0, |at| at.saturating_add(1))
    }

    /// Of the windows named like one of `names` (in lower case) that `fits` accepts: the one on
    /// `tags`, or else the one that had the focus last, or else any.
    #[must_use]
    pub fn window_named(
        &self,
        names: &[String],
        tags: TagMask,
        fits: impl Fn(u64) -> bool,
    ) -> Option<u64> {
        let meant: Vec<u64> = self
            .window_order
            .iter()
            .copied()
            .filter(|&id| self.is_named(id, names) && fits(id))
            .collect();
        let there = |id: &u64| {
            self.windows
                .get(id)
                .is_some_and(|win| win.tags.intersects(tags))
        };
        let recent = || self.focus_history.iter().rev().copied();
        meant
            .iter()
            .copied()
            .find(there)
            .or_else(|| recent().find(|id| meant.contains(id)))
            .or_else(|| meant.first().copied())
    }

    fn is_named(&self, id: u64, names: &[String]) -> bool {
        self.windows.get(&id).is_some_and(|win| {
            !win.is_scratchpad_hidden() && names.contains(&win.app_id.to_lowercase())
        })
    }

    /// The windows on `tags` that are named like one of `names` (in lower case).
    #[must_use]
    pub fn windows_named_on(&self, names: &[String], tags: TagMask) -> Vec<u64> {
        let here = |id: &u64| {
            self.windows
                .get(id)
                .is_some_and(|win| win.tags.intersects(tags))
        };
        let order = self.window_order.iter().copied();
        order
            .filter(|id| here(id) && self.is_named(*id, names))
            .collect()
    }

    /// Sets the layout of `tags` on `output`, whether or not they are shown. `false`, having
    /// changed nothing, if there is no such output or layout.
    pub fn set_layout_of(&mut self, output: &str, tags: TagMask, layout: LayoutId) -> bool {
        // Written by hand; it may be another word for one.
        let known = Some(layout).filter(|&id| self.layouts.registry.contains(id));
        let Some(layout) = known.or_else(|| self.layouts.registry.resolve(layout.as_str())) else {
            return false;
        };
        let Some((_, shown)) = self.output_view(Some(output)) else {
            return false;
        };
        if shown == tags {
            return self.set_layout_on(output, layout);
        }
        let Some(mut state) = self.tag_arrangement(output, tags) else {
            return false;
        };
        state.layout = layout;
        if let Some(out) = self.outputs.get_mut(output) {
            out.per_tag_layout.insert(tags.bits(), state);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ProtoError, Rect, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::workspace::NewWindowSpec;

    fn core(new_window: &str) -> Result<CompositorCore, ProtoError> {
        let config = format!("[tiling]\nnew_window = \"{new_window}\"\n");
        let mut core = CompositorCore::new(TrellisConfig::parse_and_validate(&config)?)?;
        let screen = Rect {
            x: 0,
            y: 0,
            width: 1200,
            height: 900,
        };
        core.connect_output("eDP-1", screen);
        Ok(core)
    }

    fn open(core: &mut CompositorCore, app_id: &str) -> u64 {
        core.map_window(NewWindowSpec {
            app_id: app_id.to_owned(),
            title: String::new(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        })
    }

    fn position(core: &CompositorCore, id: u64) -> Option<u16> {
        Some(core.window_placement(id)?.position?.0)
    }

    #[test]
    fn the_master_of_a_scene_stays_until_the_user_puts_another_one_there() -> Result<(), ProtoError>
    {
        for place in ["master", "end", "after_focused"] {
            let mut core = core(place)?;
            let slicer = open(&mut core, "slicer");
            let other = open(&mut core, "other");
            assert!(core.settle_in_scene(slicer, TagMask::TAG_ONE, true, &[]));
            assert_eq!(position(&core, slicer), Some(1), "{place}");
            let _ = open(&mut core, "third");
            assert_eq!(position(&core, slicer), Some(1), "{place}: pushed aside");
            let to = WindowMove {
                window_id: other,
                position: Some(1),
                ..WindowMove::default()
            };
            assert!(core.place_window(&to));
            let _ = open(&mut core, "fourth");
            assert_ne!(position(&core, slicer), Some(1), "{place}: the user chose");
        }
        Ok(())
    }

    #[test]
    fn windows_and_layouts_of_workspaces_out_of_sight() -> Result<(), ProtoError> {
        let mut core = core("master")?;
        let four = TagMask::from_raw(0b1000);
        let (a, b) = (open(&mut core, "Web"), open(&mut core, "web"));
        let names = ["web".to_owned()];
        assert_eq!(
            core.window_named(&names, four, |_| true),
            Some(b),
            "the last one used"
        );
        assert!(core.settle_in_scene(a, four, false, &[]));
        assert_eq!(core.focused_window_id(), Some(b));
        assert_eq!(
            core.window_named(&names, four, |_| true),
            Some(a),
            "the one there"
        );
        assert_eq!(core.windows_named_on(&names, four), [a]);
        assert_eq!(core.window_named(&names, four, |_| false), None);

        assert!(core.set_layout_of("eDP-1", four, LayoutId::MONOCLE));
        assert_eq!(core.primary_output_view().1, LayoutId::TILE);
        core.view_tags(four);
        assert_eq!(core.primary_output_view().1, LayoutId::MONOCLE);
        assert!(core.set_layout_of("eDP-1", four, LayoutId::FLOATING));
        assert!(!core.set_layout_of("eDP-1", four, LayoutId::literal("nonesuch")));
        assert!(!core.set_layout_of("HDMI-9", four, LayoutId::TILE));
        assert_eq!(core.primary_output_view().1, LayoutId::FLOATING);
        Ok(())
    }
}
