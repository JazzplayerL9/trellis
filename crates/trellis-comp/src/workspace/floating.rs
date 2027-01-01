//! Windows that are not in the tiling: which ones, where, and which is on top.
//!
//! A window floats for one of two reasons: it does so itself ([`ManagedWindow::floating`], the
//! choice of the user, a rule or the AI), or its tag shows the floating layout, where every
//! window does. How a window *behaves* follows [`CompositorCore::floats`], which covers both;
//! what is undone or saved is the window's own choice.
//!
//! # Places
//! The floating layout leaves windows where the tiling had them. Once a window is moved or
//! resized there, or while it floats by itself, that place is remembered: it gets it back
//! whenever it floats again, and across a reload. A window that never had one gets up to two
//! thirds of the work area, in the middle.
//!
//! # Stacking
//! A new window is on top, and so is one the user clicks, chooses with the keyboard or makes
//! floating. Pointing at a window gives it the focus but does not raise it, or moving the
//! pointer across the screen would shuffle the windows. The tiling order is a separate one and
//! never changes with this.

use trellis_proto::{LayoutId, Rect};

use super::{CompositorCore, ManagedWindow};
use crate::headless_render::Framebuffer;
use crate::layout::center_rect;
use crate::rules::WindowKind;

/// How much of a floating window stays on its output, whoever moves it.
const VISIBLE: i32 = 32;
/// How far a new window is put from one that is already at the same place.
const CASCADE: i32 = 32;

/// Two thirds of `side`: the most a window gets that never had a floating size.
fn two_thirds(side: u32) -> u32 {
    (side / 3).saturating_mul(2).max(1)
}

/// `rect` moved so that a corner of it stays on `output`, with a size that can be drawn.
fn within_reach(rect: Rect, output: Option<Rect>) -> Rect {
    let width = rect.width.clamp(1, Framebuffer::MAX_SIDE);
    let height = rect.height.clamp(1, Framebuffer::MAX_SIDE);
    // Not `clamp`: it panics when min > max, which happens for tiny outputs/windows
    // (e.g. a nested window resized below 64 px). Prefer the lower bound then.
    let keep = |at: i32, size: u32, start: i32, space: u32| {
        let end = start.saturating_add(i32::try_from(space).unwrap_or(i32::MAX));
        let size = i32::try_from(size).unwrap_or(i32::MAX);
        let low = start.saturating_sub(size).saturating_add(VISIBLE);
        let high = end.saturating_sub(VISIBLE).max(start);
        at.min(high).max(low)
    };
    let (x, y) = output.map_or((rect.x, rect.y), |out| {
        (
            keep(rect.x, width, out.x, out.width),
            keep(rect.y, height, out.y, out.height),
        )
    });
    Rect {
        x,
        y,
        width,
        height,
    }
}

impl CompositorCore {
    /// Whether window `id` floats now: by itself, or because its tag shows the floating layout.
    #[must_use]
    pub fn floats(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|win| self.is_floating(win))
    }

    pub(super) fn is_floating(&self, win: &ManagedWindow) -> bool {
        win.floating || self.layout_floats(win)
    }

    /// Whether the layout of `win`'s tag lets every window float. For a tag that is not shown,
    /// that is the layout it will have.
    fn layout_floats(&self, win: &ManagedWindow) -> bool {
        self.outputs.get(&win.output).is_some_and(|out| {
            let layout = if win.tags.intersects(out.selected_tags) {
                Some(out.layout)
            } else {
                out.per_tag_layout
                    .get(&win.tags.bits())
                    .map(|tag| tag.layout)
            };
            layout == Some(LayoutId::FLOATING)
        })
    }

    /// Where window `id` is, and where its menus may be: the part of its output that the bar
    /// leaves free, or all of it if the window is fullscreen.
    #[must_use]
    pub fn room_around(&self, id: u64) -> Option<(Rect, Rect)> {
        let win = self.windows.get(&id)?;
        let out = self.outputs.get(&win.output)?;
        let room = if win.is_fullscreen() {
            out.geometry
        } else {
            self.work_area_for(out.geometry, out.insets)
        };
        Some((win.geometry, room))
    }

    fn output_rect_of(&self, id: u64) -> Option<Rect> {
        let win = self.windows.get(&id)?;
        self.outputs.get(&win.output).map(|out| out.geometry)
    }

    /// Moves/resizes a **floating** window (see [`Self::floats`]; dragged, or an X11 app's own
    /// `ConfigureRequest`) and remembers the place, keeping at least a 32 px corner of it on its
    /// output so it can never be lost off-screen. Tiled windows are owned by the layout and are
    /// left unchanged; a fullscreen one goes there when it stops being fullscreen. Returns the
    /// geometry the window actually has afterwards, or `None` if `id` is unknown.
    pub fn set_floating_geometry(&mut self, id: u64, requested: Rect) -> Option<Rect> {
        let floats = self.floats(id);
        let output = self.output_rect_of(id);
        let place = self.below_its_tabs(id, within_reach(requested, output));
        let win = self.windows.get_mut(&id)?;
        if floats {
            win.set_windowed_geometry(place);
            win.free_place = Some(place);
        }
        Some(win.geometry)
    }

    /// Keeps `id` reachable if it floats and its output shrank, without remembering the place.
    pub(super) fn keep_in_reach(&mut self, id: u64) {
        let output = self.output_rect_of(id);
        if self.floats(id)
            && let Some(win) = self.windows.get_mut(&id)
        {
            win.set_windowed_geometry(within_reach(win.windowed_geometry(), output));
        }
    }

    /// Gives window `id` the floating place it had before a reload. To be called before
    /// [`Self::apply_restored_window_placement`], which puts a tile back into its slot.
    pub fn restore_floating_place(&mut self, id: u64, place: Rect) {
        let place = within_reach(place, self.output_rect_of(id));
        if let Some(win) = self.windows.get_mut(&id) {
            win.set_windowed_geometry(place);
            win.free_place = Some(place);
        }
    }

    /// The place to save for a reload: where `id` floats, or where it last did.
    #[must_use]
    pub fn floating_place(&self, id: u64) -> Option<Rect> {
        let win = self.windows.get(&id)?;
        if self.is_floating(win) {
            return Some(win.windowed_geometry());
        }
        win.free_place
    }

    /// Puts the shown windows of `output` that float only by its layout back where they were
    /// moved to. The others stay where they are.
    pub(super) fn put_back_free_windows(&mut self, output: &str) {
        let Some(out) = self.outputs.get(output) else {
            return;
        };
        if out.layout != LayoutId::FLOATING {
            return;
        }
        for win in self.windows.values_mut() {
            if win.output == output
                && !win.floating
                && win.tags.intersects(out.selected_tags)
                && let Some(place) = win.free_place
            {
                win.set_windowed_geometry(within_reach(place, Some(out.geometry)));
            }
        }
    }

    /// Places a window that has just been mapped into the floating layout and has no size of
    /// its own yet. Any other window is left alone.
    pub fn place_new_window(&mut self, id: u64) {
        if let Some(area) = self.work_area_of(id) {
            self.place_new_sized(id, (two_thirds(area.width), two_thirds(area.height)));
        }
    }

    /// [`Self::place_new_window`] with a size: in the middle, a step away from a window that is
    /// there already. One that swallows its terminal takes the terminal's place.
    pub(super) fn place_new_sized(&mut self, id: u64, (width, height): (u32, u32)) {
        let (Some(area), Some(win)) = (self.work_area_of(id), self.windows.get(&id)) else {
            return;
        };
        if win.floating || !self.layout_floats(win) {
            return;
        }
        let terminal = win.swallows_terminal.and_then(|t| self.windows.get(&t));
        let chosen = terminal
            .map(ManagedWindow::windowed_geometry)
            .or(win.free_place);
        let place = chosen.unwrap_or_else(|| {
            let size = (width.min(area.width), height.min(area.height));
            let mut place = center_rect(area, size.0, size.1);
            let taken = |at: Rect| {
                self.windows.values().any(|other| {
                    let there = other.windowed_geometry();
                    other.id != id
                        && self.is_on_display(other.id)
                        && (there.x, there.y) == (at.x, at.y)
                })
            };
            for _ in 0..8 {
                if !taken(place) {
                    break;
                }
                place.x = place.x.saturating_add(CASCADE);
                place.y = place.y.saturating_add(CASCADE);
            }
            place
        });
        if let Some(win) = self.windows.get_mut(&id) {
            win.set_windowed_geometry(place);
        }
    }

    /// Makes the focused window float by itself, or puts it back into the tiling. `false`,
    /// changing nothing, without a focused window or if it is fullscreen.
    pub fn toggle_floating(&mut self) -> bool {
        let Some(win) = self.focused_window.and_then(|id| self.windows.get(&id)) else {
            return false;
        };
        if win.is_fullscreen() {
            return false;
        }
        let (id, floating) = (win.id, !win.floating);
        self.set_own_floating(id, floating);
        self.relayout_all();
        true
    }

    /// Changes whether `id` floats by itself; the caller lays out again. A window that comes
    /// out of the tiling goes where it floated last, or to the middle. In the floating layout
    /// nothing moves.
    pub(super) fn set_own_floating(&mut self, id: u64, floating: bool) {
        let floated = self.floats(id);
        let output = self.output_rect_of(id);
        let area = self.work_area_of(id).unwrap_or_default();
        let Some(win) = self.windows.get_mut(&id) else {
            return;
        };
        if win.floating == floating {
            return;
        }
        win.floating = floating;
        let now = win.windowed_geometry();
        if floated {
            win.free_place = Some(now);
        } else {
            let place = win.free_place.map_or_else(
                || {
                    center_rect(
                        area,
                        now.width.min(two_thirds(area.width)),
                        now.height.min(two_thirds(area.height)),
                    )
                },
                |place| within_reach(place, output),
            );
            win.set_windowed_geometry(place);
        }
        if floating {
            let _ = self.raise_window(id);
        }
    }

    /// Floats window `id`, which turned out to be a dialog after it was mapped. `false` if a rule
    /// tiles it all the same, or if it is fullscreen.
    pub fn float_as_dialog(&mut self, id: u64) -> bool {
        let Some(win) = self.windows.get(&id).filter(|win| !win.is_fullscreen()) else {
            return false;
        };
        let kind = WindowKind::DialogOrModal;
        if !self.rules.evaluate(&win.app_id, &win.title, kind).floating {
            return false;
        }
        // It joined a group before anyone knew.
        self.take_out_dialog(id);
        self.set_own_floating(id, true);
        self.relayout_all();
        true
    }

    /// Puts the dialog `id` with a frame of `size` over the middle of `parent`, or of the work
    /// area, and wholly inside that area. `true` if it moved or changed its size.
    pub fn place_dialog(&mut self, id: u64, size: (u32, u32), parent: Option<u64>) -> bool {
        let Some(area) = self.work_area_of(id) else {
            return false;
        };
        let size = (size.0.min(area.width), size.1.min(area.height));
        if parent.is_none()
            && let Some(place) = self.place_by_rules(id, size)
        {
            return self.set_dialog_frame(id, place, area);
        }
        let parent = parent
            .filter(|&parent| self.is_on_display(parent))
            .filter(|&parent| self.output_rect_of(parent) == self.output_rect_of(id))
            .and_then(|parent| self.windows.get(&parent));
        let mut place = center_rect(area, size.0, size.1);
        if let Some(over) = parent.map(|parent| parent.geometry) {
            place.x = middle_of(over.x, over.width, place.width);
            place.y = middle_of(over.y, over.height, place.height);
        }
        self.set_dialog_frame(id, place, area)
    }

    /// The client of the dialog `id` drew it at another size: its frame, now `size`, stays
    /// where it is as far as it fits. `true` if anything changed.
    pub fn resize_dialog(&mut self, id: u64, size: (u32, u32)) -> bool {
        let (Some(area), Some(win)) = (self.work_area_of(id), self.windows.get(&id)) else {
            return false;
        };
        let now = win.geometry;
        let size = (size.0.min(area.width), size.1.min(area.height));
        // Tiled by the user, or nothing new; its place, maybe half off the screen, is the user's.
        if win.is_fullscreen() || !self.is_floating(win) || (now.width, now.height) == size {
            return false;
        }
        let place = Rect {
            width: size.0,
            height: size.1,
            ..now
        };
        self.set_dialog_frame(id, place, area)
    }

    fn set_dialog_frame(&mut self, id: u64, mut place: Rect, area: Rect) -> bool {
        place.x = kept_within(place.x, place.width, area.x, area.width);
        place.y = kept_within(place.y, place.height, area.y, area.height);
        let before = self.windows.get(&id).map(|win| win.geometry);
        self.set_floating_geometry(id, place) != before
    }

    /// Puts window `id` on top of the other floating ones. `true` if that changes the picture.
    pub fn raise_window(&mut self, id: u64) -> bool {
        if !self.windows.contains_key(&id) || self.stacking.last() == Some(&id) {
            return false;
        }
        self.stacking.retain(|&other| other != id);
        self.stacking.push(id);
        self.floats(id)
    }

    /// Where window `id` is in the stack of floating windows; higher is further up.
    #[must_use]
    pub fn stack_position(&self, id: u64) -> usize {
        self.stacking
            .iter()
            .position(|&other| other == id)
            .unwrap_or(0)
    }
}

/// Where something `len` long starts to have the same middle as `over_len` from `over` on.
fn middle_of(over: i32, over_len: u32, len: u32) -> i32 {
    let half = |len: u32| i32::try_from(len / 2).unwrap_or(0);
    over.saturating_add(half(over_len))
        .saturating_sub(half(len))
}

/// The start nearest to `at` that keeps `len` inside the `room` from `from` on.
fn kept_within(at: i32, len: u32, from: i32, room: u32) -> i32 {
    let spare = i32::try_from(room.saturating_sub(len)).unwrap_or(0);
    at.clamp(from, from.saturating_add(spare))
}

#[cfg(test)]
mod tests {
    use trellis_proto::{ProtoError, TrellisConfig};

    use super::*;
    use crate::actions::{ActionOutcome, CompositorAction};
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
                width: 1200,
                height: 900,
            },
        );
        let ids = (0..windows).map(|n| map(&mut core, n)).collect();
        Ok((core, ids))
    }

    fn map(core: &mut CompositorCore, n: usize) -> u64 {
        core.map_window(NewWindowSpec {
            app_id: format!("w{n}"),
            title: String::new(),
            initial_size: (400, 300),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        })
    }

    fn at(core: &CompositorCore, id: u64) -> Option<Rect> {
        core.window_placement(id).map(|p| p.geometry)
    }

    const PLACE: Rect = Rect {
        x: 111,
        y: 222,
        width: 333,
        height: 244,
    };

    #[test]
    fn the_layout_makes_windows_float_and_keeps_their_places_per_tag() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let [a, b] = *ids.as_slice() else {
            return Ok(());
        };
        let tiles = (at(&core, a), at(&core, b));
        assert_eq!(core.set_floating_geometry(a, PLACE), tiles.0);
        core.set_layout(LayoutId::FLOATING);
        assert!(core.floats(a) && core.floats(b));
        assert!(core.export_wm_state().windows.iter().all(|w| w.floating));
        assert_eq!(
            (at(&core, a), at(&core, b)),
            tiles,
            "entering moves nothing"
        );
        assert!(
            !core.swap_tiles(a, b)
                && core
                    .grip_tile(a, trellis_pointer::Edges::RIGHT, (0.0, 0.0))
                    .is_none()
        );

        assert_eq!(core.set_floating_geometry(a, PLACE), Some(PLACE));
        // Another tag has its own layout; this one's windows float on, unseen.
        core.view_tags(TagMask::from_raw(0b10));
        assert!(core.floats(a));
        core.view_tags(TagMask::TAG_ONE);
        assert_eq!(at(&core, a), Some(PLACE), "after another tag");

        for layout in [LayoutId::MONOCLE, LayoutId::TILE] {
            core.set_layout(layout);
            assert!(!core.floats(a));
            assert_ne!(at(&core, a), Some(PLACE));
            core.set_layout(LayoutId::FLOATING);
            assert_eq!(at(&core, a), Some(PLACE), "back from {layout:?}");
        }
        core.set_layout(LayoutId::TILE);
        assert_eq!((at(&core, a), at(&core, b)), tiles);
        assert_eq!(core.window_placement(a).map(|p| p.floating), Some(false));
        Ok(())
    }

    #[test]
    fn toggling_floats_a_window_in_the_middle_and_remembers_its_place() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(1)?;
        let [a] = *ids.as_slice() else {
            return Ok(());
        };
        let toggle = |core: &mut CompositorCore| {
            core.execute_action(CompositorAction::ToggleFloating) == ActionOutcome::RelayoutRequired
        };
        let tile = at(&core, a);
        let area = core.work_area_of(a).unwrap_or_default();
        assert!(toggle(&mut core));
        let size = (two_thirds(area.width), two_thirds(area.height));
        assert_eq!(at(&core, a), Some(center_rect(area, size.0, size.1)));
        let _ = core.set_floating_geometry(a, PLACE);
        assert!(toggle(&mut core));
        assert_eq!(at(&core, a), tile);
        assert!(toggle(&mut core));
        assert_eq!(at(&core, a), Some(PLACE));

        assert!(core.set_fullscreen(a, true));
        assert!(!toggle(&mut core), "a fullscreen window");
        assert!(!core.set_fullscreen(a, false));
        assert_eq!(core.window_placement(a).map(|p| p.floating), Some(true));

        // In the floating layout only the flag changes.
        core.set_layout(LayoutId::FLOATING);
        assert!(toggle(&mut core));
        assert_eq!(at(&core, a), Some(PLACE));
        assert_eq!(core.window_placement(a).map(|p| p.floating), Some(false));
        core.set_layout(LayoutId::TILE);
        assert_eq!(at(&core, a), tile);
        Ok(())
    }

    #[test]
    fn new_windows_in_the_floating_layout_do_not_hide_each_other() -> Result<(), ProtoError> {
        let (mut core, _) = core_with(0)?;
        core.set_layout(LayoutId::FLOATING);
        let (a, b) = (map(&mut core, 0), map(&mut core, 1));
        let area = core.work_area_of(a).unwrap_or_default();
        let middle = center_rect(area, 400, 300);
        assert_eq!(at(&core, a), Some(middle));
        let next = Rect {
            x: middle.x.saturating_add(CASCADE),
            y: middle.y.saturating_add(CASCADE),
            ..middle
        };
        assert_eq!(at(&core, b), Some(next));
        assert!(core.stack_position(b) > core.stack_position(a));
        core.place_new_window(b);
        assert_eq!(at(&core, b).map(|r| r.width), Some(two_thirds(area.width)));
        Ok(())
    }

    #[test]
    fn the_keyboard_raises_what_it_chooses_and_the_order_of_tiles_stays() -> Result<(), ProtoError>
    {
        let (mut core, ids) = core_with(3)?;
        let [a, b, c] = *ids.as_slice() else {
            return Ok(());
        };
        core.set_layout(LayoutId::FLOATING);
        core.focus_window(Some(b));
        assert!(
            core.stack_position(c) > core.stack_position(b),
            "only focus"
        );
        core.cycle_focus(false);
        assert!(core.stack_position(a) > core.stack_position(c));
        assert!(core.show_and_focus_window(b));
        assert!(core.stack_position(b) > core.stack_position(a));
        assert_eq!(core.window_order, [a, b, c]);
        Ok(())
    }

    #[test]
    fn a_window_over_a_fullscreen_one_may_float_by_the_layout() -> Result<(), ProtoError> {
        let (mut core, ids) = core_with(2)?;
        let [a, b] = *ids.as_slice() else {
            return Ok(());
        };
        core.set_layout(LayoutId::FLOATING);
        assert!(core.set_fullscreen(b, true));
        core.focus_window(Some(a));
        assert!(core.is_fullscreen(b) && core.is_above_fullscreen(a));
        core.set_layout(LayoutId::TILE);
        assert!(!core.is_fullscreen(b), "a tile has the focus now");
        Ok(())
    }
}
