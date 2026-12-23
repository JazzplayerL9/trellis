//! Wayland side of layout transactions (decisions live in [`crate::transaction`]).
//!
//! What this module adds to [`HeadlessWaylandState`]:
//! - **Recording**: after every relayout, `push_all_toplevel_configures` reports the layout
//!   and the configure serials it sent to [`HeadlessWaylandState::record_layout`].
//! - **Saved buffers**: while a window is a transaction member, the first new buffer of each
//!   of its surfaces moves the old one (or "no buffer") into `saved_buffers`; every render
//!   path draws the saved entry instead of the live one ([`HeadlessWaylandState::shm_for`],
//!   [`HeadlessWaylandState::dmabuf_for`]). A saved `dmabuf` keeps its `wl_buffer`
//!   unreleased until the commit, like sway's saved buffers.
//! - **Ghosts**: a tiled window that closes, or unmaps by committing a null buffer (`foot`
//!   does that before it destroys its window), moves its surfaces' buffers into a
//!   [`ClosingSnapshot`] that is drawn in its old tile until the transaction commits.
//! - **Presented layout**: [`HeadlessWaylandState::presented_wm_state`] is the core's
//!   [`WmState`] with members moved back to their previous geometry and windows new to the
//!   tiled layout left out. Every frame (CPU, GPU `wl_shm`, GPU `dmabuf`, the cached base
//!   frame with its window cards, CPU output capture) is built from it.
//! - **Readiness and commit**: each commit of a member's root surface reports its acked
//!   serial (or, for X11, its buffer size); the frame after the last answer, or after
//!   [`crate::transaction::LAYOUT_TRANSACTION_TIMEOUT`], shows the new layout.
//! - **Fail closed**: the session lock, the start of Privacy Blackout and output changes
//!   commit the transaction at once and free every saved buffer and snapshot.
//!
//! Known limit: `xdg_popup`s of a member window are placed from the core's (new) geometry,
//! so a menu that is open during a relayout may sit a few pixels off for up to the timeout.

use std::collections::HashMap;
use std::time::Instant;

use smithay::backend::allocator::Buffer as _;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use smithay::wayland::compositor::{
    TraversalAction, get_parent, with_states, with_surface_tree_upward,
};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use smithay::wayland::viewporter::ViewportCachedState;
use trellis_proto::{Rect, WmState};

use super::{
    CapturedShmBuffer, CommittedDmabuf, DmabufSurfacePlacement, FloatingShmPlacement,
    HeadlessWaylandState, WindowBorderOverlay, build_dmabuf_placement,
    shm_physical_size_from_states, subsurface_loc,
};
use crate::transaction::{LayoutEntry, Presented, ReadyWhen, RelayoutOutcome};

/// What a surface of a transaction member showed when the transaction started.
#[derive(Debug)]
pub(super) enum SavedBuffer {
    /// No buffer: draw nothing for this surface until the commit.
    Nothing,
    /// A `wl_shm` frame.
    Shm(CapturedShmBuffer),
    /// A GPU buffer, held unreleased until the commit.
    Dmabuf(CommittedDmabuf),
}

/// One surface of a closed window's last frame.
#[derive(Debug)]
struct SnapshotSurface {
    /// The (now dead) surface's id: the GPU texture cache key.
    id: ObjectId,
    /// Surface origin relative to the window's top-left corner, logical pixels.
    offset: Point<i32, Logical>,
    /// The frame and the physical size it was drawn at.
    content: SnapshotContent,
}

#[derive(Debug)]
enum SnapshotContent {
    Shm {
        buffer: CapturedShmBuffer,
        phys_w: u32,
        phys_h: u32,
    },
    Dmabuf {
        committed: CommittedDmabuf,
        viewport: ViewportCachedState,
    },
}

/// Where one surface of a closing window's tree sits, read before its buffers are moved.
struct TreeSurface {
    id: ObjectId,
    /// Origin relative to the window's top-left corner, logical pixels.
    offset: Point<i32, Logical>,
    viewport: ViewportCachedState,
    /// Physical size its `wl_shm` frame is drawn at (`(0, 0)` without one).
    phys: (u32, u32),
}

/// A closed tiled window's last frame, drawn in its old tile until the transaction commits.
#[derive(Debug, Default)]
pub struct ClosingSnapshot {
    surfaces: Vec<SnapshotSurface>,
}

impl HeadlessWaylandState {
    /// The layout as it is on screen: the core's [`WmState`] with every member of a pending
    /// layout transaction at its previous geometry, and windows new to the tiled layout left
    /// out until the transaction commits. Equal to the core's state when none is pending.
    ///
    /// Use it for everything drawn; use [`crate::CompositorCore::export_wm_state`] for the
    /// truth (IPC, the bar, input).
    #[must_use]
    pub fn presented_wm_state(&self) -> WmState {
        let mut wm = self.core.export_wm_state();
        if self.layout_txn.is_pending() {
            wm.windows
                .retain_mut(|window| match self.layout_txn.presented(window.id) {
                    Presented::Live => true,
                    Presented::At(rect) => {
                        window.geometry = rect;
                        true
                    }
                    Presented::Hidden => false,
                });
        }
        wm
    }

    /// `true` while a layout transaction is pending (tests and diagnostics).
    #[must_use]
    pub const fn layout_transaction_pending(&self) -> bool {
        self.layout_txn.is_pending()
    }

    /// The `wl_shm` frame to draw for `id`: the saved one while it is a member's surface.
    pub(super) fn shm_for(&self, id: &ObjectId) -> Option<&CapturedShmBuffer> {
        match self.saved_buffers.get(id) {
            Some(SavedBuffer::Shm(buffer)) => Some(buffer),
            Some(SavedBuffer::Nothing | SavedBuffer::Dmabuf(_)) => None,
            None => self.shm_buffers.get(id),
        }
    }

    /// The GPU buffer to draw for `id`: the saved one while it is a member's surface.
    pub(super) fn dmabuf_for(&self, id: &ObjectId) -> Option<&CommittedDmabuf> {
        match self.saved_buffers.get(id) {
            Some(SavedBuffer::Dmabuf(committed)) => Some(committed),
            Some(SavedBuffer::Nothing | SavedBuffer::Shm(_)) => None,
            None => self.dmabuf_buffers.get(id),
        }
    }

    /// `true` if a saved buffer or a ghost holds a GPU buffer (so frames need the GPU path).
    pub(super) fn transaction_holds_dmabuf(&self) -> bool {
        self.saved_buffers
            .values()
            .any(|saved| matches!(saved, SavedBuffer::Dmabuf(_)))
            || self.layout_txn.ghosts().any(|ghost| {
                ghost
                    .snapshot
                    .surfaces
                    .iter()
                    .any(|s| matches!(s.content, SnapshotContent::Dmabuf { .. }))
            })
    }

    /// `true` if `id` is a saved surface or a ghost's surface (GPU texture cache pruning).
    pub(super) fn transaction_keeps_surface(&self, id: &ObjectId) -> bool {
        matches!(self.saved_buffers.get(id), Some(SavedBuffer::Shm(_)))
            || self
                .layout_txn
                .ghosts()
                .any(|ghost| ghost.snapshot.surfaces.iter().any(|s| &s.id == id))
    }

    /// Core window id owning `surface`'s tree (Wayland toplevel or managed X11 window).
    pub(super) fn window_id_for_surface_tree(&self, surface: &WlSurface) -> Option<u64> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let root_id = root.id();
        if let Some(tracked) = self.toplevels.get(&root_id) {
            return Some(tracked.window_id);
        }
        self.x11_windows.values().find_map(|x11| {
            x11.window_id.filter(|_| {
                x11.surface
                    .wl_surface()
                    .is_some_and(|wl| wl.id() == root_id)
            })
        })
    }

    /// Saves what surface `id` shows now, the first time a member's surface changes buffer.
    pub(super) fn save_member_buffer(&mut self, id: &ObjectId) {
        if self.saved_buffers.contains_key(id) {
            return;
        }
        let saved = if let Some(buffer) = self.shm_buffers.remove(id) {
            SavedBuffer::Shm(buffer)
        } else if let Some(committed) = self.dmabuf_buffers.remove(id) {
            SavedBuffer::Dmabuf(committed)
        } else {
            SavedBuffer::Nothing
        };
        self.saved_buffers.insert(id.clone(), saved);
    }

    /// Reports the layout after a relayout. `waits` holds, per window, the configure serial
    /// (Wayland) or buffer size (X11) a resized window must answer with.
    pub(super) fn record_layout(&mut self, waits: &HashMap<u64, ReadyWhen>) {
        let wm = self.core.export_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let entries: Vec<LayoutEntry> = wm
            .windows
            .iter()
            .filter(|w| (w.tag_mask & active_tags) != 0)
            .map(|w| {
                let shown_size = self
                    .layout_txn
                    .shown_tiled_rect(w.id)
                    .map(|r| (r.width, r.height));
                let resized = shown_size != Some((w.geometry.width, w.geometry.height));
                LayoutEntry {
                    id: w.id,
                    rect: w.geometry,
                    tiled: !w.floating,
                    wait: waits.get(&w.id).copied().filter(|_| resized),
                }
            })
            .collect();
        let outcome = self.layout_txn.relayout(Instant::now(), &entries);
        if outcome == RelayoutOutcome::Committed || self.session_locked {
            // While locked only the lock surface is drawn; nothing may be held for later.
            self.finish_layout_transaction();
        }
    }

    /// Reports a commit of `surface` (a toplevel's root surface) to the pending transaction.
    pub(super) fn note_window_commit(&mut self, surface: &WlSurface) {
        if !self.layout_txn.is_pending() {
            return;
        }
        let surf_id = surface.id();
        let (window_id, acked) = if let Some(tracked) = self.toplevels.get(&surf_id) {
            let acked = with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|data| data.lock().ok())
                    .and_then(|role| role.current_serial)
            });
            (tracked.window_id, acked.map(u32::from))
        } else if let Some(id) = self.x11_windows.values().find_map(|x11| {
            x11.window_id.filter(|_| {
                x11.surface
                    .wl_surface()
                    .is_some_and(|wl| wl.id() == surf_id)
            })
        }) {
            (id, None)
        } else {
            return;
        };
        let logical_size = self.committed_logical_size(&surf_id);
        // The last answer makes the transaction due; `tick_layout_transaction` runs right after
        // this dispatch, before the next frame is drawn, and commits it.
        let _ = self
            .layout_txn
            .notify_commit(window_id, acked, logical_size);
    }

    /// Logical size of the live buffer committed to surface `id`, if any.
    pub(super) fn committed_logical_size(&self, id: &ObjectId) -> Option<(u32, u32)> {
        self.shm_buffers.get(id).map_or_else(
            || {
                self.dmabuf_buffers.get(id).map(|committed| {
                    let size = committed.dmabuf.size();
                    let scale = committed.buffer_scale.max(1);
                    (
                        u32::try_from(size.w).unwrap_or(0) / scale,
                        u32::try_from(size.h).unwrap_or(0) / scale,
                    )
                })
            },
            |buf| {
                let scale = buf.buffer_scale.max(1);
                Some((buf.width / scale, buf.height / scale))
            },
        )
    }

    /// Moves a closing tiled window's buffers into a ghost drawn in its old tile until the
    /// transaction commits. Call before purging its buffers and unmapping it from the core.
    pub(crate) fn ghost_closing_window(&mut self, window_id: u64, root: &WlSurface) {
        if self.session_locked || self.layout_txn.shown_tiled_rect(window_id).is_none() {
            return;
        }
        let Some(tag_mask) = self
            .core
            .export_wm_state()
            .windows
            .iter()
            .find(|w| w.id == window_id)
            .map(|w| w.tag_mask)
        else {
            return;
        };
        let out_scale = self.output_scale.max(1);
        let geo_off = self.toplevels.get(&root.id()).map_or_else(
            || Point::from((0, 0)),
            |t| super::xdg_geometry_offset(&t.surface),
        );
        let mut layout: Vec<TreeSurface> = Vec::new();
        with_surface_tree_upward(
            root,
            Point::<i32, Logical>::from((-geo_off.x, -geo_off.y)),
            |_surf, states, parent| TraversalAction::DoChildren(*parent + subsurface_loc(states)),
            |surf, states, parent| {
                let id = surf.id();
                let phys = self.shm_for(&id).map_or((0, 0), |buf| {
                    shm_physical_size_from_states(states, buf, out_scale)
                });
                let viewport = *states.cached_state.get::<ViewportCachedState>().current();
                layout.push(TreeSurface {
                    id,
                    offset: *parent + subsurface_loc(states),
                    viewport,
                    phys,
                });
            },
            |_surf, _states, _loc| true,
        );
        let mut snapshot = ClosingSnapshot::default();
        for TreeSurface {
            id,
            offset,
            viewport,
            phys: (phys_w, phys_h),
        } in layout
        {
            let saved = self.saved_buffers.remove(&id);
            let live_shm = self.shm_buffers.remove(&id);
            let mut live_dmabuf = self.dmabuf_buffers.remove(&id);
            let content = match saved {
                Some(SavedBuffer::Shm(buffer)) => Some(SnapshotContent::Shm {
                    buffer,
                    phys_w,
                    phys_h,
                }),
                Some(SavedBuffer::Dmabuf(committed)) => Some(SnapshotContent::Dmabuf {
                    committed,
                    viewport,
                }),
                Some(SavedBuffer::Nothing) => None,
                None => live_shm
                    .map(|buffer| SnapshotContent::Shm {
                        buffer,
                        phys_w,
                        phys_h,
                    })
                    .or_else(|| {
                        live_dmabuf.take().map(|committed| SnapshotContent::Dmabuf {
                            committed,
                            viewport,
                        })
                    }),
            };
            // A newer GPU frame the snapshot does not show goes back to the client.
            if let Some(unused) = live_dmabuf {
                self.retire_dmabuf(unused.buffer);
            }
            if let Some(content) = content {
                snapshot.surfaces.push(SnapshotSurface {
                    id,
                    offset,
                    content,
                });
            }
        }
        if snapshot.surfaces.is_empty() {
            return;
        }
        if let Err(refused) =
            self.layout_txn
                .add_ghost(Instant::now(), window_id, tag_mask, snapshot)
        {
            self.release_snapshot(refused);
        }
    }

    /// Shows the pending layout now and frees every saved buffer and snapshot.
    pub(crate) fn finish_layout_transaction(&mut self) {
        let ghosts = self.layout_txn.commit_now();
        let had_saved = !self.saved_buffers.is_empty() || !ghosts.is_empty();
        for ghost in ghosts {
            self.release_snapshot(ghost);
        }
        let saved: Vec<SavedBuffer> = self.saved_buffers.drain().map(|(_, s)| s).collect();
        for entry in saved {
            if let SavedBuffer::Dmabuf(committed) = entry {
                self.retire_dmabuf(committed.buffer);
            }
        }
        if had_saved {
            self.redraw_hints.gpu = true;
        }
        self.surface_dirty = true;
    }

    fn release_snapshot(&mut self, snapshot: ClosingSnapshot) {
        for surface in snapshot.surfaces {
            if let SnapshotContent::Dmabuf { committed, .. } = surface.content {
                self.retire_dmabuf(committed.buffer);
            }
        }
    }

    /// Commits the pending transaction when it is due (all answered, or timed out) or must
    /// fail closed (session locked, Privacy Blackout just started). Called once per pump.
    pub(crate) fn tick_layout_transaction(&mut self, now: Instant) {
        let blackout_started = self
            .layout_txn
            .observe_blackout(self.core.privacy_gate().is_active());
        if self.layout_txn.is_pending()
            && (self.session_locked || blackout_started || self.layout_txn.due(now))
        {
            self.finish_layout_transaction();
        }
    }

    /// Ghost frames visible on `active_tags` as GPU `wl_shm` placements and borders.
    pub(super) fn ghost_shm_placements<'a>(
        &'a self,
        active_tags: u16,
        out_scale: u32,
        border: (u32, trellis_proto::config::RgbaColor),
        placements: &mut Vec<FloatingShmPlacement<'a>>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        for ghost in self.layout_txn.ghosts() {
            if (ghost.tag_mask & active_tags) == 0 {
                continue;
            }
            let clip = physical_clip(ghost.rect, out_scale);
            let mut drew = false;
            for surface in &ghost.snapshot.surfaces {
                if let SnapshotContent::Shm {
                    buffer,
                    phys_w,
                    phys_h,
                } = &surface.content
                {
                    let (x, y) = physical_origin(ghost.rect, surface.offset, out_scale);
                    placements.push(FloatingShmPlacement {
                        surface_id: surface.id.clone(),
                        buffer,
                        phys_x: x,
                        phys_y: y,
                        phys_w: *phys_w,
                        phys_h: *phys_h,
                        clip_rect: clip,
                    });
                    drew = true;
                }
            }
            if drew {
                borders.push(ghost_border(ghost.rect, out_scale, border));
            }
        }
    }

    /// Ghost frames visible on `active_tags` as GPU `dmabuf` placements and borders.
    pub(super) fn ghost_dmabuf_placements(
        &self,
        active_tags: u16,
        out_scale: u32,
        border: (u32, trellis_proto::config::RgbaColor),
        placements: &mut Vec<DmabufSurfacePlacement>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        for ghost in self.layout_txn.ghosts() {
            if (ghost.tag_mask & active_tags) == 0 {
                continue;
            }
            let clip = physical_clip(ghost.rect, out_scale);
            let mut drew = false;
            for surface in &ghost.snapshot.surfaces {
                if let SnapshotContent::Dmabuf {
                    committed,
                    viewport,
                } = &surface.content
                {
                    let loc = Point::from((
                        ghost.rect.x.saturating_add(surface.offset.x),
                        ghost.rect.y.saturating_add(surface.offset.y),
                    ));
                    placements.push(build_dmabuf_placement(
                        committed, *viewport, loc, out_scale, clip,
                    ));
                    drew = true;
                }
            }
            if drew {
                borders.push(ghost_border(ghost.rect, out_scale, border));
            }
        }
    }

    /// Draws ghost `wl_shm` frames visible on `active_tags` into a CPU framebuffer.
    pub(super) fn composite_ghosts_cpu(
        &self,
        fb: &mut crate::headless_render::Framebuffer,
        active_tags: u16,
        out_scale: u32,
        border: (u32, trellis_proto::config::RgbaColor),
    ) {
        for ghost in self.layout_txn.ghosts() {
            if (ghost.tag_mask & active_tags) == 0 {
                continue;
            }
            let clip = ghost_border(ghost.rect, out_scale, border).rect;
            let mut drew = false;
            for surface in &ghost.snapshot.surfaces {
                if let SnapshotContent::Shm { buffer, .. } = &surface.content {
                    let (x, y) = physical_origin(ghost.rect, surface.offset, out_scale);
                    let blit_scale = (out_scale / buffer.buffer_scale.max(1)).max(1);
                    fb.blit_rgba_scaled_clipped(
                        x,
                        y,
                        buffer.width,
                        buffer.height,
                        &buffer.rgba,
                        blit_scale,
                        clip,
                    );
                    drew = true;
                }
            }
            if drew {
                fb.stroke_rect(clip, border.0, border.1);
            }
        }
    }
}

/// Physical top-left of a ghost surface.
fn physical_origin(rect: Rect, offset: Point<i32, Logical>, out_scale: u32) -> (i32, i32) {
    let scale = i32::try_from(out_scale).unwrap_or(1);
    (
        rect.x.saturating_add(offset.x).saturating_mul(scale),
        rect.y.saturating_add(offset.y).saturating_mul(scale),
    )
}

/// A logical window rectangle in physical output pixels.
fn physical_clip(rect: Rect, out_scale: u32) -> Rectangle<i32, Physical> {
    let scale = i32::try_from(out_scale).unwrap_or(1);
    Rectangle::new(
        Point::from((rect.x.saturating_mul(scale), rect.y.saturating_mul(scale))),
        Size::from((
            i32::try_from(rect.width.saturating_mul(out_scale)).unwrap_or(1),
            i32::try_from(rect.height.saturating_mul(out_scale)).unwrap_or(1),
        )),
    )
}

/// The unfocused border a ghost is drawn with (the window it shows no longer exists).
fn ghost_border(
    rect: Rect,
    out_scale: u32,
    (thickness, color): (u32, trellis_proto::config::RgbaColor),
) -> WindowBorderOverlay {
    let scale = i32::try_from(out_scale).unwrap_or(1);
    WindowBorderOverlay {
        rect: Rect {
            x: rect.x.saturating_mul(scale),
            y: rect.y.saturating_mul(scale),
            width: rect.width.saturating_mul(out_scale),
            height: rect.height.saturating_mul(out_scale),
        },
        thickness,
        color,
    }
}
