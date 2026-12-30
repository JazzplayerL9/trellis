//! What dragging with the mouse asks of the layout.
//!
//! The geometry is worked out by `trellis-pointer` and the drag itself lives in the Wayland
//! frontend (`wayland_headless::pointer_drag`); this part only answers and applies.

use trellis_proto::Rect;

use super::CompositorCore;

impl CompositorCore {
    /// The usable area of the output window `id` is on: without bars.
    #[must_use]
    pub fn work_area_of(&self, id: u64) -> Option<Rect> {
        let out = self.outputs.get(&self.windows.get(&id)?.output)?;
        Some(self.work_area_for(out.geometry, out.insets))
    }

    /// Whether window `id` is a tile among others on screen that could take its place. The
    /// floating layout has none, and the layouts that show one window at a time neither.
    fn is_shown_tile(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|win| {
            !win.floating
                && win.windowed.is_none()
                && self.is_on_display(id)
                && self
                    .outputs
                    .get(&win.output)
                    .and_then(|out| self.layout_info(out.layout))
                    .is_some_and(|info| !info.floating && !info.single)
        })
    }

    /// Swaps the places of two tiles on the same output. `false`, changing nothing, if either
    /// is not a tile on screen or the layout shows only one window at a time.
    pub fn swap_tiles(&mut self, one: u64, other: u64) -> bool {
        let output = |id: u64| self.windows.get(&id).map(|win| win.output.as_str());
        if one == other
            || output(one) != output(other)
            || !self.is_shown_tile(one)
            || !self.is_shown_tile(other)
        {
            return false;
        }
        let place = |id: u64| self.window_order.iter().position(|&w| w == id);
        let (Some(a), Some(b)) = (place(one), place(other)) else {
            return false;
        };
        self.window_order.swap(a, b);
        self.relayout_all();
        true
    }

    /// The share of the master area next to window `id` and the width it is a share of, if both
    /// a master and a stack area are on screen there.
    #[must_use]
    pub fn master_split(&self, id: u64) -> Option<(f32, u32)> {
        if !self.is_shown_tile(id) {
            return None;
        }
        let name = &self.windows.get(&id)?.output;
        let out = self.outputs.get(name)?;
        let tiles = self
            .windows
            .values()
            .filter(|win| &win.output == name && !win.floating && self.is_on_display(win.id))
            .count();
        (tiles > usize::from(out.nmaster)).then(|| {
            // What the layout divides: the area `trellis-layout` tiles before it takes the
            // gaps off, so the divider follows the pointer.
            let tiling = &self.config.tiling;
            let gaps = trellis_layout::Gaps {
                inner: tiling.inner_gap_px,
                outer: tiling.outer_gap_px,
            };
            let area = gaps.area(self.work_area_for(out.geometry, out.insets));
            (out.mfact, area.width)
        })
    }

    /// Sets the share of the master area on the output of window `id`, within the same limits
    /// as [`Self::adjust_mfact`]. `true` if that changed it.
    pub fn set_master_share(&mut self, id: u64, share: f32) -> bool {
        let Some(out) = self
            .windows
            .get(&id)
            .and_then(|win| self.outputs.get_mut(&win.output))
        else {
            return false;
        };
        let share = share.clamp(0.1, 0.9);
        if !share.is_finite() || (out.mfact - share).abs() < f32::EPSILON {
            return false;
        }
        out.mfact = share;
        out.save_current_tag_layout();
        self.relayout_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use trellis_proto::{LayoutId, ProtoError, TrellisConfig};

    use super::*;
    use crate::rules::WindowKind;
    use crate::tags::TagMask;
    use crate::workspace::NewWindowSpec;

    fn core_with(windows: usize) -> Result<(CompositorCore, Vec<u64>), ProtoError> {
        let mut config = TrellisConfig::default();
        config.rules.clear();
        let mut core = CompositorCore::new(config)?;
        core.connect_output(
            "one",
            Rect {
                x: 0,
                y: 0,
                width: 1000,
                height: 700,
            },
        );
        let ids = (0..windows)
            .map(|n| {
                core.map_window(NewWindowSpec {
                    app_id: format!("w{n}"),
                    title: String::new(),
                    initial_size: (400, 300),
                    kind: WindowKind::Normal,
                    parent_terminal_id: None,
                })
            })
            .collect();
        Ok((core, ids))
    }

    fn at(core: &CompositorCore, id: u64) -> Option<Rect> {
        core.window_placement(id).map(|p| p.geometry)
    }

    fn pair(ids: &[u64]) -> Result<(u64, u64), ProtoError> {
        if let [a, b, ..] = *ids {
            return Ok((a, b));
        }
        Err(ProtoError::Validation {
            field: "test".to_owned(),
            reason: "two windows".to_owned(),
        })
    }

    #[test]
    fn swapping_exchanges_the_two_places_and_nothing_else() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(3)?;
        let (a, b) = pair(&ids)?;
        let (_, c) = pair(ids.get(1..).unwrap_or_default())?;
        let (ra, rb, rc) = (at(&core, a), at(&core, b), at(&core, c));
        assert!(core.swap_tiles(a, c));
        assert_eq!((at(&core, a), at(&core, b), at(&core, c)), (rc, rb, ra));
        assert!(!core.swap_tiles(a, a));
        assert!(!core.swap_tiles(a, 999));
        Ok(())
    }

    #[test]
    fn only_tiles_side_by_side_on_screen_swap() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let (a, b) = pair(&ids)?;
        core.set_layout(LayoutId::MONOCLE);
        assert!(!core.swap_tiles(a, b));
        assert_eq!(core.master_split(a), None);
        core.set_layout(LayoutId::TILE);
        assert!(core.set_fullscreen(b, true));
        assert!(!core.swap_tiles(a, b));
        let _ = core.set_fullscreen(b, false);
        assert!(core.swap_tiles(a, b));
        core.focus_window(Some(b));
        core.send_focused_to_tags(TagMask::from_raw(2));
        assert!(!core.swap_tiles(a, b));
        assert_eq!(core.master_split(a), None, "no stack area is left");
        Ok(())
    }

    #[test]
    fn the_master_share_is_set_within_its_limits() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let (a, b) = pair(&ids)?;
        let share = |core: &CompositorCore| core.master_split(b).map_or(0.0, |(share, _)| share);
        let tiles = [a, b].map(|id| at(&core, id).map_or(0, |rect| rect.width));
        // What the layout divides: both tiles, each with the gap taken off it added again.
        let gap = u32::from(core.config().tiling.inner_gap_px);
        assert_eq!(
            core.master_split(a).map(|(_, width)| width),
            Some(tiles.iter().sum::<u32>() + 2 * gap)
        );
        assert!(core.set_master_share(a, 0.7));
        assert!((share(&core) - 0.7).abs() < 1e-6);
        assert!(!core.set_master_share(a, 0.7), "nothing changed");
        assert!(core.set_master_share(a, 5.0));
        assert!((share(&core) - 0.9).abs() < 1e-6);
        assert!(core.set_master_share(a, -5.0));
        assert!((share(&core) - 0.1).abs() < 1e-6);
        assert!(!core.set_master_share(a, f32::NAN));
        assert!(!core.set_master_share(999, 0.5));
        Ok(())
    }

    #[test]
    fn the_work_area_leaves_the_bar_out() -> Result<(), ProtoError> {
        let (core, ids) = core_with(1)?;
        let area = ids.first().and_then(|&id| core.work_area_of(id));
        assert_eq!(area.map(|a| (a.x, a.width)), Some((0, 1000)));
        assert!(area.is_some_and(|a| a.y > 0 && a.height < 700));
        assert_eq!(core.work_area_of(999), None);
        Ok(())
    }
}
