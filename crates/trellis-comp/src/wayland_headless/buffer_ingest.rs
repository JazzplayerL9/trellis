//! Takes the buffers of a committed surface tree into the compositor's own store.
//!
//! A `wl_shm` buffer is copied into [`CapturedShmBuffer::rgba`] and released at once; a GPU
//! buffer is kept by reference. This is the only code that writes stored frames.
//!
//! # Damage-limited copies
//! A commit that says what it changed (`wl_surface.damage_buffer` / `damage`) copies only
//! those rectangles into the frame already stored for the surface, and records them so the
//! GPU texture cache can upload just as little ([`BufferDamage`]). Everything else makes a
//! full copy into a new frame: no damage sent, the first buffer, a new size, scale or
//! format, or surface damage on a transformed or viewport-cropped buffer. The rules and the
//! research behind them are in [`shm_store`](super::shm_store).
//!
//! # Invariants
//! - **Complete frames:** `rgba` is always a whole, tightly packed frame. A partial copy
//!   changes bytes inside it and never its length.
//! - **Honest damage gives exact frames:** if the client's damage covers what it changed since
//!   its last commit, the stored frame equals a full copy of the new buffer. A client that
//!   under-reports keeps its own stale pixels, as in every compositor.
//! - **Only the live frame is written:** a partial copy goes into `shm_buffers` and nowhere
//!   else. Frames saved by a layout transaction and closing snapshots are *moved* out of
//!   `shm_buffers`, so they are never written again, and the member's next commit finds no
//!   live frame and makes a full copy.
//! - **One instance, one history:** [`CapturedShmBuffer::instance`] is unique per stored
//!   frame and survives in-place updates. Two frames with the same instance and the same
//!   damage sequence number hold the same pixels, which is what lets a texture be updated in
//!   place.
//! - **Damage never accumulates:** every commit empties `SurfaceAttributes::damage`, buffer
//!   or not. Smithay appends to it on every commit and expects the compositor to drain it;
//!   before this module nothing did, and each surface grew a list for as long as it lived.
//! - **No read outside the pool:** the buffer's geometry is checked against the pool's
//!   current length on every commit ([`PoolLayout::checked`]), and damage is clamped to the
//!   buffer before it is used. A pool whose file was truncated is handled by Smithay's
//!   `SIGBUS` guard: the copy reads zeros, the access is reported as failed, the client gets
//!   a protocol error, and the frame it was updating is marked wholly changed.

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Transform;
use smithay::wayland::compositor::{
    BufferAssignment, Damage, SurfaceAttributes, TraversalAction, send_surface_state,
    with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shm::{BufferData, with_buffer_contents};
use smithay::wayland::viewporter::ViewportCachedState;
use tracing::warn;

use super::shm_store::{
    BufRect, BufferDamage, LayoutError, PoolLayout, RawDamage, copy_rows, resolve_damage,
};
use super::{CapturedShmBuffer, CommittedDmabuf, HeadlessWaylandState};

/// What one surface of a committed tree brought.
struct SurfaceCommit {
    id: ObjectId,
    assignment: BufferAssignment,
    buffer_scale: u32,
    damage: Vec<RawDamage>,
    /// Surface coordinates map to buffer pixels by the scale alone (no transform, no
    /// viewport).
    plain_mapping: bool,
}

/// What copying a `wl_shm` buffer came to.
enum ShmCopy {
    /// These rectangles of the live frame were overwritten.
    Updated { rects: Vec<BufRect>, bytes: u64 },
    /// A new frame (its `instance` and `revision` not yet stamped).
    Fresh(CapturedShmBuffer),
    /// The buffer cannot be shown (bad geometry, unknown format); the surface keeps what it
    /// had.
    Refused,
}

const fn raw_damage(damage: &Damage) -> RawDamage {
    match damage {
        Damage::Surface(r) => RawDamage::Surface {
            x: r.loc.x,
            y: r.loc.y,
            w: r.size.w,
            h: r.size.h,
        },
        Damage::Buffer(r) => RawDamage::Buffer {
            x: r.loc.x,
            y: r.loc.y,
            w: r.size.w,
            h: r.size.h,
        },
    }
}

/// Copies the buffer `data` describes out of its pool: the damage of `commit` into `live`
/// if that frame has the same geometry and format, otherwise everything into a new frame.
/// Sets `touched_live` before the first byte of `live` is written.
///
/// # Safety
/// `pool` must be valid for reads of `pool_len` bytes for the whole call.
unsafe fn copy_from_pool(
    pool: *const u8,
    pool_len: usize,
    data: BufferData,
    commit: &SurfaceCommit,
    live: Option<&mut CapturedShmBuffer>,
    touched_live: &mut bool,
) -> ShmCopy {
    let scale = commit.buffer_scale.max(1);
    let opaque = match data.format {
        wl_shm::Format::Xrgb8888 => true,
        wl_shm::Format::Argb8888 => false,
        _ => return ShmCopy::Refused,
    };
    let layout = match PoolLayout::checked(
        (data.width, data.height),
        data.stride,
        data.offset,
        pool_len,
    ) {
        Ok(layout) => layout,
        Err(LayoutError::TooLarge) => {
            warn!(
                width = data.width,
                height = data.height,
                "ignoring oversized wl_shm buffer"
            );
            return ShmCopy::Refused;
        }
        Err(LayoutError::Malformed | LayoutError::OutsidePool) => return ShmCopy::Refused,
    };
    let damage = resolve_damage(
        &commit.damage,
        layout.width(),
        layout.height(),
        scale,
        commit.plain_mapping,
    );
    if let (Some(live), Some(rects)) = (live, damage)
        && live.same_layout(layout, scale, opaque)
    {
        *touched_live = true;
        // SAFETY: the caller guarantees `pool` is readable for `pool_len` bytes, and `layout`
        // was checked against that length just now.
        let bytes = unsafe { copy_rows(pool, layout, &mut live.rgba, &rects, opaque) };
        return ShmCopy::Updated { rects, bytes };
    }
    let Some(whole) = BufRect::whole(layout.width(), layout.height()) else {
        return ShmCopy::Refused;
    };
    // Zeroed pages come from the kernel untouched; the copy below is the only pass.
    let mut rgba = vec![0_u8; layout.rgba_len()];
    // SAFETY: as above.
    let _ = unsafe { copy_rows(pool, layout, &mut rgba, &[whole], opaque) };
    ShmCopy::Fresh(CapturedShmBuffer {
        width: layout.width(),
        height: layout.height(),
        buffer_scale: scale,
        revision: 0,
        instance: 0,
        opaque,
        damage: BufferDamage::default(),
        rgba,
    })
}

impl CapturedShmBuffer {
    /// Whether a buffer of this geometry and format can be copied into this frame in place.
    fn same_layout(&self, layout: PoolLayout, buffer_scale: u32, opaque: bool) -> bool {
        self.width == layout.width()
            && self.height == layout.height()
            && self.buffer_scale == buffer_scale
            && self.opaque == opaque
            && self.rgba.len() == layout.rgba_len()
    }
}

impl HeadlessWaylandState {
    /// A number no stored frame has had before (never `0`).
    pub(super) fn next_shm_stamp(&mut self) -> u64 {
        self.next_shm_revision = self.next_shm_revision.wrapping_add(1).max(1);
        self.next_shm_revision
    }

    /// Copies `buffer` into the store for the surface of `commit`: the damaged rectangles
    /// into the live frame when that is possible, otherwise the whole buffer into a new frame.
    fn ingest_shm_buffer(&mut self, buffer: &WlBuffer, commit: &SurfaceCommit, presented: bool) {
        let mut touched_live = false;
        let live = self.shm_buffers.get_mut(&commit.id);
        let copied = with_buffer_contents(buffer, |pool, pool_len, data| {
            // SAFETY: Smithay guarantees `pool` is readable for `pool_len` bytes while this
            // closure runs.
            unsafe { copy_from_pool(pool, pool_len, data, commit, live, &mut touched_live) }
        });
        let stamp = self.next_shm_stamp();
        match copied {
            Ok(ShmCopy::Updated { rects, bytes }) => {
                if let Some(live) = self.shm_buffers.get_mut(&commit.id) {
                    live.revision = stamp;
                    live.damage.record(rects);
                }
                self.perf.note_shm_commit(bytes);
            }
            Ok(ShmCopy::Fresh(mut fresh)) => {
                fresh.revision = stamp;
                fresh.instance = stamp;
                self.perf
                    .note_shm_commit(u64::try_from(fresh.rgba.len()).unwrap_or(u64::MAX));
                self.shm_buffers.insert(commit.id.clone(), fresh);
            }
            Ok(ShmCopy::Refused) => return,
            Err(err) => {
                // The pool went away under the copy (Smithay has sent the client a protocol
                // error). Rows already written are zeros or half a frame: nobody may assume
                // they know which, so the frame becomes a new one.
                if touched_live && let Some(live) = self.shm_buffers.get_mut(&commit.id) {
                    live.revision = stamp;
                    live.instance = stamp;
                    live.damage = BufferDamage::default();
                } else {
                    return;
                }
                warn!(error = %err, "a wl_shm pool became unreadable during a partial copy");
            }
        }
        // The per-surface GPU texture cache uploads only this surface; the base frame never
        // needs rebuilding for a wl_shm commit. A surface that is not on screen needs no
        // frame at all.
        self.redraw_hints.gpu |= presented;
    }

    /// Stores GPU buffer `buffer` for the surface of `commit`.
    fn ingest_dmabuf(
        &mut self,
        buffer: WlBuffer,
        dmabuf: smithay::backend::allocator::dmabuf::Dmabuf,
        commit: &SurfaceCommit,
        presented: bool,
    ) {
        let _ = self.shm_buffers.remove(&commit.id);
        let number = self.next_shm_stamp();
        let replaced = self.dmabuf_buffers.insert(
            commit.id.clone(),
            CommittedDmabuf {
                dmabuf,
                buffer,
                buffer_scale: commit.buffer_scale,
                commit: number,
            },
        );
        if let Some(old) = replaced {
            // A new frame of an existing GPU surface: only the GPU passes need to run again
            // (none, if it is not on screen); the CPU base frame is unchanged.
            self.retire_dmabuf(old.buffer);
            self.redraw_hints.gpu |= presented;
        } else {
            // First buffer of this surface: it may change what the base shows.
            self.surface_dirty = true;
        }
    }

    /// Reads what every surface of `root`'s tree committed: takes the attached buffers, and
    /// always empties the damage lists (see the module invariants). The flag says whether a
    /// surface without a new buffer waits for a frame callback: no redraw will answer it.
    fn collect_tree_commits(&self, root: &WlSurface) -> (Vec<SurfaceCommit>, bool) {
        let scale_i32 = i32::try_from(self.output_scale.max(1)).unwrap_or(1);
        let mut commits: Vec<SurfaceCommit> = Vec::new();
        let mut callback_only = false;
        with_surface_tree_upward(
            root,
            (),
            |_surf, _states, ()| TraversalAction::DoChildren(()),
            |surf, states, ()| {
                self.output.enter(surf);
                send_surface_state(surf, states, scale_i32, Transform::Normal);
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let current = attrs.current();
                let buffer_scale = u32::try_from(current.buffer_scale)
                    .ok()
                    .filter(|&s| s >= 1)
                    .unwrap_or(1);
                let assignment = current.buffer.take();
                let damage = std::mem::take(&mut current.damage);
                let untransformed = current.buffer_transform == WlTransform::Normal;
                let waits_for_frame = !current.frame_callbacks.is_empty();
                drop(attrs);
                let Some(assignment) = assignment else {
                    // Damage without a new buffer changes nothing we store: the previous
                    // buffer was copied and released at its own commit.
                    callback_only |= waits_for_frame;
                    return;
                };
                let viewport = *states.cached_state.get::<ViewportCachedState>().current();
                commits.push(SurfaceCommit {
                    id: surf.id(),
                    assignment,
                    buffer_scale,
                    damage: damage.iter().map(raw_damage).collect(),
                    plain_mapping: untransformed
                        && viewport.src.is_none()
                        && viewport.dst.is_none(),
                });
            },
            |_surf, _states, ()| true,
        );
        (commits, callback_only)
    }

    /// Damage requests waiting on any mapped window's surface tree. Always `0` between
    /// commits (see the module invariants); a diagnostic for tests.
    #[must_use]
    pub fn undrained_damage_requests(&self) -> usize {
        let mut waiting = 0_usize;
        for tracked in self.toplevels.values() {
            with_surface_tree_upward(
                tracked.surface.wl_surface(),
                (),
                |_surf, _states, ()| TraversalAction::DoChildren(()),
                |_surf, states, ()| {
                    let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                    waiting = waiting.saturating_add(attrs.current().damage.len());
                },
                |_surf, _states, ()| true,
            );
        }
        waiting
    }

    /// Takes the buffers committed on `root`'s surface tree into the store.
    pub(super) fn ingest_surface_tree_buffers(&mut self, root: &WlSurface) {
        let (commits, callback_only) = self.collect_tree_commits(root);
        if callback_only && self.surface_tree_is_presented(root) {
            self.frame_callbacks.owed = true;
        }
        if commits.is_empty() {
            return;
        }
        // Commits of a tree that is not on screen store their buffers and ask for no frame
        // (see `frame_pacing`).
        let presented = self.surface_tree_is_presented(root);
        // A transaction member keeps showing what it had when the transaction started.
        let member = self.layout_txn.is_pending()
            && self
                .window_id_for_surface_tree(root)
                .is_some_and(|id| self.layout_txn.keeps_old_buffers(id));
        for commit in commits {
            if member {
                self.save_member_buffer(&commit.id);
            }
            match &commit.assignment {
                BufferAssignment::NewBuffer(buf) => {
                    if let Ok(dmabuf) = get_dmabuf(buf) {
                        self.ingest_dmabuf(buf.clone(), dmabuf.clone(), &commit, presented);
                    } else {
                        if let Some(old) = self.dmabuf_buffers.remove(&commit.id) {
                            self.retire_dmabuf(old.buffer);
                        }
                        let began = self.within.begin();
                        self.ingest_shm_buffer(buf, &commit, presented);
                        self.within.end("copying pictures", began);
                        buf.release();
                    }
                }
                BufferAssignment::Removed => {
                    let _ = self.shm_buffers.remove(&commit.id);
                    if let Some(old) = self.dmabuf_buffers.remove(&commit.id) {
                        self.retire_dmabuf(old.buffer);
                    }
                    self.redraw_hints.gpu |= presented;
                }
            }
        }
    }
}
