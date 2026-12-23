//! Wayland handlers for screen capture: `ext-image-copy-capture-v1`,
//! `ext-image-capture-source-v1` (output and toplevel sources) and
//! `ext-foreign-toplevel-list-v1`.
//!
//! Policy, research notes and honest limits are in [`crate::capture`]. This module is a child
//! of `wayland_headless` so it can read the compositor's window and buffer tables directly.
//!
//! Every global here is created with [`CaptureGlobal`], whose `can_view` admits only clients
//! accepted on the trusted capture socket. Capture requests are queued during dispatch and
//! fulfilled afterwards, either on the CPU by [`HeadlessWaylandServer::pump_once`] or by a GPU
//! backend through [`HeadlessWaylandState::take_pending_captures`] and
//! [`HeadlessWaylandState::complete_capture`]. Privacy is checked when a session starts, when
//! a job is taken, and again right before pixels are written.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use smithay::reexports::wayland_protocols::ext::foreign_toplevel_list::v1::server::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1::{
        self, ExtForeignToplevelImageCaptureSourceManagerV1,
    },
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::{wl_output, wl_shm};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Clock, Monotonic};
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_upward};
use smithay::wayland::shm::with_buffer_contents_mut;
use smithay::wayland::viewporter::ViewportCachedState;
use tracing::debug;
use trellis_proto::config::RgbaColor;
use trellis_proto::{Rect, StateSnapshot};

use super::{
    DmabufSurfacePlacement, FloatingShmPlacement, HeadlessWaylandState, TrellisClientData,
    build_dmabuf_placement, shm_physical_size_from_states, subsurface_loc, xdg_geometry_offset,
};
use crate::capture::{
    BufferMismatch, CapturedImage, FrameRequestError, FrameRequests, ShmBufferLayout,
    ShmCaptureFormat, capture_size, check_capture_allowed, check_shm_layout, encode_for_shm,
    toplevel_list_allowed,
};
use crate::headless_render::{Framebuffer, render_desktop_snapshot};
use crate::runtime_config::format_local_clock_with;
use smithay::utils::{Logical, Point, Rectangle, Size};

/// Version advertised for every capture global (all four protocols are at version 1).
const CAPTURE_GLOBAL_VERSION: u32 = 1;

/// Global data for every capture global; its `can_view` admits only trusted clients.
#[derive(Debug, Clone, Copy)]
pub struct CaptureGlobal;

/// Whether `client` connected through the trusted capture socket.
fn client_is_capture_trusted(client: &Client) -> bool {
    client
        .get_data::<TrellisClientData>()
        .is_some_and(|data| data.capture_trusted)
}

/// What a capture source shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// The whole (single) output.
    Output,
    /// One window, by compositor window id.
    Window(u64),
}

/// User data of an `ext_image_capture_source_v1`: its target, or `None` for an output this
/// compositor does not own.
#[derive(Debug, Clone, Copy)]
pub struct CaptureSourceData(Option<CaptureTarget>);

/// User data of an `ext_foreign_toplevel_handle_v1`.
#[derive(Debug, Clone, Copy)]
pub struct ToplevelHandleData {
    window_id: u64,
}

/// Why a backend could not produce the pixels for a capture.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureRenderError {
    /// The source shows GPU (`dmabuf`) content and this backend renders captures on the CPU.
    #[error("the source has GPU content and this backend captures on the CPU")]
    NeedsGpu,
    /// The window or output went away.
    #[error("the capture source no longer exists")]
    SourceGone,
    /// GPU rendering or readback failed.
    #[error("GPU capture failed: {0}")]
    Gpu(String),
}

/// One `wl_shm` or `dmabuf` surface of a window, positioned in capture pixels.
#[derive(Debug, Clone)]
pub enum CaptureLayer<'a> {
    /// A `wl_shm` surface.
    Shm(FloatingShmPlacement<'a>),
    /// A GPU `dmabuf` surface.
    Dmabuf(DmabufSurfacePlacement),
}

/// A window's surfaces in paint order (bottom first), relative to the window's top-left
/// corner, for a `width` x `height` capture.
#[derive(Debug, Clone)]
pub struct WindowCaptureScene<'a> {
    /// Capture width in physical pixels.
    pub width: u32,
    /// Capture height in physical pixels.
    pub height: u32,
    /// Surfaces to paint, bottom first. Each is clipped to the capture.
    pub layers: Vec<CaptureLayer<'a>>,
}

/// A capture waiting for its pixels.
#[derive(Debug)]
pub struct PendingCapture {
    frame: ObjectId,
    target: CaptureTarget,
    paint_cursors: bool,
}

impl PendingCapture {
    /// What to capture.
    #[must_use]
    pub const fn target(&self) -> CaptureTarget {
        self.target
    }

    /// Whether the client asked for the pointer to be painted (honored for outputs only).
    #[must_use]
    pub const fn paint_cursors(&self) -> bool {
        self.paint_cursors
    }
}

#[derive(Debug)]
struct SessionEntry {
    resource: ExtImageCopyCaptureSessionV1,
    target: Option<CaptureTarget>,
    paint_cursors: bool,
    stopped: bool,
    size: (u32, u32),
    frame: Option<ObjectId>,
}

#[derive(Debug)]
struct FrameEntry {
    resource: ExtImageCopyCaptureFrameV1,
    session: ObjectId,
    requests: FrameRequests,
    buffer: Option<WlBuffer>,
}

#[derive(Debug)]
struct PublishedToplevel {
    title: String,
    app_id: String,
    handles: Vec<ExtForeignToplevelHandleV1>,
}

/// How many capture protocol objects the compositor is tracking.
///
/// For diagnostics and leak checks: every count returns to zero once the capture clients
/// have destroyed their objects or disconnected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureObjectCounts {
    /// Live `ext_image_copy_capture_session_v1` objects.
    pub sessions: usize,
    /// Live `ext_image_copy_capture_frame_v1` objects.
    pub frames: usize,
    /// Frames whose `capture` request is waiting for pixels.
    pub pending: usize,
    /// Bound `ext_foreign_toplevel_list_v1` objects that have not sent `stop`.
    pub lists: usize,
    /// Live `ext_foreign_toplevel_handle_v1` objects, over all lists.
    pub handles: usize,
}

/// Capture bookkeeping kept in [`HeadlessWaylandState`].
#[derive(Debug)]
pub(super) struct CaptureProtocolState {
    /// Opaque per-instance value mixed into toplevel identifiers so they are never reused.
    generation: u32,
    sessions: HashMap<ObjectId, SessionEntry>,
    frames: HashMap<ObjectId, FrameEntry>,
    /// Frames whose `capture` was accepted, oldest first.
    pending: Vec<ObjectId>,
    lists: Vec<ExtForeignToplevelListV1>,
    published: BTreeMap<u64, PublishedToplevel>,
}

impl CaptureProtocolState {
    /// Creates the four capture globals (visible to trusted clients only) and empty tables.
    pub(super) fn new(dh: &DisplayHandle) -> Self {
        let _ = dh.create_global::<HeadlessWaylandState, ExtImageCopyCaptureManagerV1, _>(
            CAPTURE_GLOBAL_VERSION,
            CaptureGlobal,
        );
        let _ = dh.create_global::<HeadlessWaylandState, ExtOutputImageCaptureSourceManagerV1, _>(
            CAPTURE_GLOBAL_VERSION,
            CaptureGlobal,
        );
        let _ = dh.create_global::<
            HeadlessWaylandState,
            ExtForeignToplevelImageCaptureSourceManagerV1,
            _,
        >(CAPTURE_GLOBAL_VERSION, CaptureGlobal);
        let _ = dh.create_global::<HeadlessWaylandState, ExtForeignToplevelListV1, _>(
            CAPTURE_GLOBAL_VERSION,
            CaptureGlobal,
        );
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        Self {
            generation: nanos ^ std::process::id().rotate_left(16),
            sessions: HashMap::new(),
            frames: HashMap::new(),
            pending: Vec::new(),
            lists: Vec::new(),
            published: BTreeMap::new(),
        }
    }
}

fn send_constraints(session: &ExtImageCopyCaptureSessionV1, (width, height): (u32, u32)) {
    session.shm_format(wl_shm::Format::Argb8888);
    session.shm_format(wl_shm::Format::Xrgb8888);
    session.buffer_size(width, height);
    session.done();
}

fn post_frame_error(frame: &ExtImageCopyCaptureFrameV1, err: FrameRequestError) {
    let code = match err {
        FrameRequestError::NoBuffer => ext_image_copy_capture_frame_v1::Error::NoBuffer,
        FrameRequestError::InvalidDamage => {
            ext_image_copy_capture_frame_v1::Error::InvalidBufferDamage
        }
        FrameRequestError::AlreadyCaptured => {
            ext_image_copy_capture_frame_v1::Error::AlreadyCaptured
        }
    };
    frame.post_error(code, err.to_string());
}

/// Copies `image` into the client's `wl_shm` `buffer`, which must be `want` sized.
fn write_into_shm(
    buffer: &WlBuffer,
    image: &CapturedImage,
    want: (u32, u32),
) -> Result<(), BufferMismatch> {
    with_buffer_contents_mut(buffer, |ptr, pool_len, data| {
        let format = match data.format {
            wl_shm::Format::Argb8888 => ShmCaptureFormat::Argb8888,
            wl_shm::Format::Xrgb8888 => ShmCaptureFormat::Xrgb8888,
            _ => return Err(BufferMismatch::Format),
        };
        let layout = ShmBufferLayout {
            width: data.width,
            height: data.height,
            stride: data.stride,
            offset: data.offset,
            pool_len,
        };
        let _end = check_shm_layout(layout, want)?;
        let encoded = encode_for_shm(image, format);
        let row_bytes = usize::try_from(want.0)
            .ok()
            .and_then(|w| w.checked_mul(4))
            .ok_or(BufferMismatch::Bounds)?;
        let stride = usize::try_from(data.stride).map_err(|_| BufferMismatch::Bounds)?;
        let offset = usize::try_from(data.offset).map_err(|_| BufferMismatch::Bounds)?;
        for (row, src) in encoded.chunks_exact(row_bytes).enumerate() {
            let start = row
                .checked_mul(stride)
                .and_then(|r| r.checked_add(offset))
                .ok_or(BufferMismatch::Bounds)?;
            // SAFETY: `check_shm_layout` proved `offset + stride * (rows - 1) + row_bytes <=
            // pool_len`, `encoded` has exactly `rows` rows of `row_bytes`, and `ptr` points at
            // the start of a mapping at least `pool_len` bytes long. Raw copies (no `&mut [u8]`)
            // keep a client writing the pool at the same time from causing undefined behavior.
            unsafe {
                std::ptr::copy_nonoverlapping(src.as_ptr(), ptr.add(start), row_bytes);
            }
        }
        Ok(())
    })
    .map_err(|_| BufferMismatch::NotShm)?
}

fn monotonic_now() -> Duration {
    Clock::<Monotonic>::new().now().into()
}

impl HeadlessWaylandState {
    /// Whether a window with `window_id` has a client surface (placeholders do not).
    fn window_has_surface(&self, window_id: u64) -> bool {
        self.toplevels.values().any(|t| t.window_id == window_id)
            || self
                .x11_windows
                .values()
                .any(|x| x.window_id == Some(window_id) && x.surface.wl_surface().is_some())
    }

    /// Physical size a capture of `target` has right now, or `None` if it cannot be captured
    /// (window gone or without a surface, empty or oversized region).
    #[must_use]
    pub fn capture_target_size(&self, target: CaptureTarget) -> Option<(u32, u32)> {
        match target {
            CaptureTarget::Output => capture_size(self.output_size, self.output_scale),
            CaptureTarget::Window(id) => {
                if !self.window_has_surface(id) {
                    return None;
                }
                let wm = self.core.export_wm_state();
                let summary = wm.windows.iter().find(|w| w.id == id)?;
                capture_size(
                    (summary.geometry.width, summary.geometry.height),
                    self.output_scale,
                )
            }
        }
    }

    /// The surfaces of window `window_id`, positioned relative to its top-left corner.
    ///
    /// Returns `None` if the window cannot be captured (see [`Self::capture_target_size`]).
    #[must_use]
    pub fn window_capture_scene(&self, window_id: u64) -> Option<WindowCaptureScene<'_>> {
        let (width, height) = self.capture_target_size(CaptureTarget::Window(window_id))?;
        let out_scale = self.output_scale.max(1);
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let (root, origin) =
            if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == window_id) {
                let geo_off = xdg_geometry_offset(&tracked.surface);
                (
                    tracked.surface.wl_surface().clone(),
                    Point::<i32, Logical>::from((
                        geo_off.x.saturating_neg(),
                        geo_off.y.saturating_neg(),
                    )),
                )
            } else {
                let x11 = self
                    .x11_windows
                    .values()
                    .find(|x| x.window_id == Some(window_id))?;
                (x11.surface.wl_surface()?, Point::from((0, 0)))
            };
        let clip = Rectangle::from_size(Size::from((
            i32::try_from(width).ok()?,
            i32::try_from(height).ok()?,
        )));
        let mut layers = Vec::new();
        with_surface_tree_upward(
            &root,
            origin,
            |_surf, states, parent_loc| {
                TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
            },
            |surf, states, parent_loc| {
                let loc = *parent_loc + subsurface_loc(states);
                if let Some(buf) = self.shm_buffers.get(&surf.id()) {
                    let (phys_w, phys_h) = shm_physical_size_from_states(states, buf, out_scale);
                    layers.push(CaptureLayer::Shm(FloatingShmPlacement {
                        surface_id: surf.id(),
                        buffer: buf,
                        phys_x: loc.x.saturating_mul(out_scale_i32),
                        phys_y: loc.y.saturating_mul(out_scale_i32),
                        phys_w,
                        phys_h,
                        clip_rect: clip,
                    }));
                } else if let Some(committed) = self.dmabuf_buffers.get(&surf.id())
                    && committed.buffer.is_alive()
                {
                    let viewport = *states.cached_state.get::<ViewportCachedState>().current();
                    layers.push(CaptureLayer::Dmabuf(build_dmabuf_placement(
                        committed, viewport, loc, out_scale, clip,
                    )));
                }
            },
            |_surf, _states, _loc| true,
        );
        Some(WindowCaptureScene {
            width,
            height,
            layers,
        })
    }

    /// Renders `target` on the CPU from the cached `wl_shm` buffers.
    ///
    /// # Errors
    /// [`CaptureRenderError::SourceGone`] if the target cannot be captured, and
    /// [`CaptureRenderError::NeedsGpu`] if it shows `dmabuf` content.
    pub fn render_capture_cpu(
        &self,
        target: CaptureTarget,
        paint_cursors: bool,
    ) -> Result<CapturedImage, CaptureRenderError> {
        let fb = match target {
            CaptureTarget::Window(id) => {
                let scene = self
                    .window_capture_scene(id)
                    .ok_or(CaptureRenderError::SourceGone)?;
                let clip = Rect {
                    x: 0,
                    y: 0,
                    width: scene.width,
                    height: scene.height,
                };
                let transparent = RgbaColor {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                };
                let mut fb = Framebuffer::new(scene.width, scene.height, transparent);
                let out_scale = self.output_scale.max(1);
                for layer in &scene.layers {
                    match layer {
                        CaptureLayer::Shm(p) => {
                            let blit_scale = (out_scale / p.buffer.buffer_scale.max(1)).max(1);
                            fb.blit_rgba_scaled_clipped(
                                p.phys_x,
                                p.phys_y,
                                p.buffer.width,
                                p.buffer.height,
                                &p.buffer.rgba,
                                blit_scale,
                                clip,
                            );
                        }
                        CaptureLayer::Dmabuf(_) => return Err(CaptureRenderError::NeedsGpu),
                    }
                }
                fb
            }
            CaptureTarget::Output => {
                if self.capture_target_size(target).is_none() {
                    return Err(CaptureRenderError::SourceGone);
                }
                if self.has_active_dmabuf_surfaces() {
                    return Err(CaptureRenderError::NeedsGpu);
                }
                // The privacy state is left at its default (inactive): capture is refused
                // during Privacy Blackout, so the blackout frame never appears in a capture.
                let snapshot = StateSnapshot {
                    config: self.core.config().clone(),
                    wm: self.core.export_wm_state(),
                    ..StateSnapshot::default()
                };
                let clock = format_local_clock_with(&self.core.config().bar.clock_format);
                let mut fb = render_desktop_snapshot(&snapshot, &clock)
                    .upscale_integer(self.output_scale.max(1));
                self.composite_shm_windows_only(&mut fb);
                if paint_cursors {
                    let (x, y, scale) = self.physical_cursor_geometry();
                    fb.draw_cursor(x, y, scale);
                }
                fb
            }
        };
        CapturedImage::new(fb.width(), fb.height(), fb.as_rgba().to_vec())
            .ok_or(CaptureRenderError::SourceGone)
    }

    /// Stops `session_id` (sends `stopped` once).
    fn stop_capture_session(&mut self, session_id: &ObjectId) {
        if let Some(session) = self.capture.sessions.get_mut(session_id)
            && !session.stopped
        {
            session.stopped = true;
            session.resource.stopped();
        }
    }

    /// Fails `frame_id` with `reason` if it is still alive.
    fn fail_capture_frame(&self, frame_id: &ObjectId, reason: FailureReason) {
        if let Some(frame) = self.capture.frames.get(frame_id)
            && frame.resource.is_alive()
        {
            frame.resource.failed(reason);
        }
    }

    /// Runs every check that needs no pixels. On failure the frame has been failed (and the
    /// session stopped where the protocol says so); on success returns the capture size.
    fn precheck_capture(&mut self, frame_id: &ObjectId) -> Option<(CaptureTarget, (u32, u32))> {
        let frame = self.capture.frames.get(frame_id)?;
        if !frame.resource.is_alive() {
            return None;
        }
        let session_id = frame.session.clone();
        let Some(session) = self.capture.sessions.get(&session_id) else {
            self.fail_capture_frame(frame_id, FailureReason::Stopped);
            return None;
        };
        let target = session.target;
        let advertised = session.size;
        if session.stopped {
            self.fail_capture_frame(frame_id, FailureReason::Stopped);
            return None;
        }
        let allowed = check_capture_allowed(self.core.privacy_gate(), self.session_locked);
        let current = target.and_then(|t| self.capture_target_size(t));
        let (Some(target), Some(size), Ok(())) = (target, current, allowed) else {
            if let Err(refusal) = allowed {
                debug!(%refusal, "screen capture refused");
            }
            self.stop_capture_session(&session_id);
            self.fail_capture_frame(frame_id, FailureReason::Stopped);
            return None;
        };
        if size != advertised {
            if let Some(session) = self.capture.sessions.get_mut(&session_id) {
                session.size = size;
                send_constraints(&session.resource, size);
            }
            self.fail_capture_frame(frame_id, FailureReason::BufferConstraints);
            return None;
        }
        Some((target, size))
    }

    /// How many capture objects are being tracked (see [`CaptureObjectCounts`]).
    #[must_use]
    pub fn capture_object_counts(&self) -> CaptureObjectCounts {
        CaptureObjectCounts {
            sessions: self.capture.sessions.len(),
            frames: self.capture.frames.len(),
            pending: self.capture.pending.len(),
            lists: self.capture.lists.len(),
            handles: self
                .capture
                .published
                .values()
                .map(|p| p.handles.len())
                .sum(),
        }
    }

    /// Takes the captures waiting for pixels. Captures that are refused (blackout, lock,
    /// source gone) or whose source changed size are failed here and not returned.
    pub fn take_pending_captures(&mut self) -> Vec<PendingCapture> {
        let pending = std::mem::take(&mut self.capture.pending);
        let mut jobs = Vec::new();
        for frame_id in pending {
            if let Some((target, _size)) = self.precheck_capture(&frame_id) {
                let paint_cursors = self
                    .capture
                    .frames
                    .get(&frame_id)
                    .and_then(|f| self.capture.sessions.get(&f.session))
                    .is_some_and(|s| s.paint_cursors);
                jobs.push(PendingCapture {
                    frame: frame_id,
                    target,
                    paint_cursors,
                });
            }
        }
        jobs
    }

    /// Delivers `rendered` for `job`: re-checks privacy and size, copies the pixels into the
    /// client's buffer, and sends `ready`, or sends `failed`.
    pub fn complete_capture(
        &mut self,
        job: &PendingCapture,
        rendered: Result<CapturedImage, CaptureRenderError>,
    ) {
        // The privacy state may have changed while the backend was rendering.
        let Some((_target, size)) = self.precheck_capture(&job.frame) else {
            return;
        };
        let image = match rendered {
            Ok(image) if (image.width(), image.height()) == size => image,
            Ok(_) => {
                self.fail_capture_frame(&job.frame, FailureReason::Unknown);
                return;
            }
            Err(err) => {
                debug!(error = %err, "screen capture could not be rendered");
                let reason = if err == CaptureRenderError::SourceGone {
                    FailureReason::Stopped
                } else {
                    FailureReason::Unknown
                };
                self.fail_capture_frame(&job.frame, reason);
                return;
            }
        };
        let Some(frame) = self.capture.frames.get(&job.frame) else {
            return;
        };
        let Some(buffer) = frame.buffer.as_ref() else {
            self.fail_capture_frame(&job.frame, FailureReason::Unknown);
            return;
        };
        match write_into_shm(buffer, &image, size) {
            Ok(()) => {
                let frame = &frame.resource;
                let (w, h) = (
                    i32::try_from(size.0).unwrap_or(i32::MAX),
                    i32::try_from(size.1).unwrap_or(i32::MAX),
                );
                let now = monotonic_now();
                let secs = now.as_secs();
                frame.transform(wl_output::Transform::Normal);
                frame.damage(0, 0, w, h);
                frame.presentation_time(
                    u32::try_from(secs >> 32).unwrap_or(0),
                    u32::try_from(secs & 0xffff_ffff).unwrap_or(0),
                    now.subsec_nanos(),
                );
                frame.ready();
            }
            Err(mismatch) => {
                debug!(%mismatch, "capture buffer does not match the session constraints");
                self.fail_capture_frame(&job.frame, FailureReason::BufferConstraints);
            }
        }
    }

    /// Renders every waiting capture on the CPU (headless and nested backends).
    pub(super) fn fulfill_pending_captures_cpu(&mut self) {
        for job in self.take_pending_captures() {
            let rendered = self.render_capture_cpu(job.target, job.paint_cursors);
            self.complete_capture(&job, rendered);
        }
    }

    /// Applies the privacy rule to running capture state: during blackout or while locked
    /// every session is stopped and the window list is emptied. Called after each dispatch.
    pub(super) fn enforce_capture_policy(&mut self) {
        let gate = self.core.privacy_gate();
        if check_capture_allowed(gate, self.session_locked).is_err() {
            let running: Vec<ObjectId> = self
                .capture
                .sessions
                .iter()
                .filter(|(_, s)| !s.stopped)
                .map(|(id, _)| id.clone())
                .collect();
            for id in running {
                self.stop_capture_session(&id);
            }
        }
        let list_allowed = toplevel_list_allowed(self.core.privacy_gate(), self.session_locked);
        self.sync_toplevel_list(list_allowed);
    }

    /// Brings every bound `ext_foreign_toplevel_list_v1` up to date with the mapped windows
    /// (or with no windows when `allowed` is false).
    fn sync_toplevel_list(&mut self, allowed: bool) {
        if self.capture.lists.is_empty() && self.capture.published.is_empty() {
            return;
        }
        let desired: BTreeMap<u64, (String, String)> = if allowed {
            self.core
                .export_wm_state()
                .windows
                .into_iter()
                .filter(|w| self.window_has_surface(w.id))
                .map(|w| (w.id, (w.title, w.app_id)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let gone: Vec<u64> = self
            .capture
            .published
            .keys()
            .filter(|id| !desired.contains_key(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(published) = self.capture.published.remove(&id) {
                for handle in published.handles.iter().filter(|h| h.is_alive()) {
                    handle.closed();
                }
            }
        }
        for (id, (title, app_id)) in desired {
            if let Some(published) = self.capture.published.get_mut(&id) {
                let title_changed = published.title != title;
                let app_id_changed = published.app_id != app_id;
                if title_changed || app_id_changed {
                    for handle in published.handles.iter().filter(|h| h.is_alive()) {
                        if title_changed {
                            handle.title(title.clone());
                        }
                        if app_id_changed {
                            handle.app_id(app_id.clone());
                        }
                        handle.done();
                    }
                    published.title = title;
                    published.app_id = app_id;
                }
                continue;
            }
            let mut published = PublishedToplevel {
                title,
                app_id,
                handles: Vec::new(),
            };
            let lists = self.capture.lists.clone();
            for list in &lists {
                self.announce_toplevel(list, id, &mut published);
            }
            self.capture.published.insert(id, published);
        }
    }

    /// Sends one toplevel to one list instance.
    fn announce_toplevel(
        &self,
        list: &ExtForeignToplevelListV1,
        window_id: u64,
        published: &mut PublishedToplevel,
    ) {
        let Ok(client) = self.display_handle.get_client(list.id()) else {
            return;
        };
        let Ok(handle) = client.create_resource::<ExtForeignToplevelHandleV1, _, Self>(
            &self.display_handle,
            list.version(),
            ToplevelHandleData { window_id },
        ) else {
            return;
        };
        list.toplevel(&handle);
        handle.identifier(trellis_proto::capture::toplevel_identifier(
            window_id,
            self.capture.generation,
        ));
        handle.title(published.title.clone());
        handle.app_id(published.app_id.clone());
        handle.done();
        published.handles.push(handle);
    }

    /// Starts a capture session on `resource` for `source`.
    fn start_capture_session(
        &mut self,
        resource: &ExtImageCopyCaptureSessionV1,
        target: Option<CaptureTarget>,
        paint_cursors: bool,
    ) {
        let allowed = check_capture_allowed(self.core.privacy_gate(), self.session_locked).is_ok();
        let size = target.and_then(|t| self.capture_target_size(t));
        let mut entry = SessionEntry {
            resource: resource.clone(),
            target,
            paint_cursors,
            stopped: false,
            size: (0, 0),
            frame: None,
        };
        if let (true, Some(size)) = (allowed, size) {
            entry.size = size;
            send_constraints(resource, size);
        } else {
            entry.stopped = true;
            resource.stopped();
        }
        self.capture.sessions.insert(resource.id(), entry);
    }
}

impl GlobalDispatch<ExtImageCopyCaptureManagerV1, CaptureGlobal> for HeadlessWaylandState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        _global_data: &CaptureGlobal,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &CaptureGlobal) -> bool {
        client_is_capture_trusted(&client)
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_manager_v1::Request::CreateSession {
                session,
                source,
                options,
            } => {
                let session = data_init.init(session, ());
                let paint_cursors = match options {
                    WEnum::Value(opts) => {
                        opts.contains(ext_image_copy_capture_manager_v1::Options::PaintCursors)
                    }
                    WEnum::Unknown(_) => {
                        manager.post_error(
                            ext_image_copy_capture_manager_v1::Error::InvalidOption,
                            "unknown capture option bits",
                        );
                        return;
                    }
                };
                let target = source.data::<CaptureSourceData>().and_then(|d| d.0);
                state.start_capture_session(&session, target, paint_cursors);
            }
            ext_image_copy_capture_manager_v1::Request::CreatePointerCursorSession {
                session,
                ..
            } => {
                // Cursor capture is not supported: its session yields only stopped sessions.
                let _ = data_init.init(session, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _cursor: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } =
            request
        {
            let session = data_init.init(session, ());
            state.start_capture_session(&session, None, false);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        session: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_session_v1::Request::CreateFrame { frame } = request {
            let frame = data_init.init(frame, ());
            let Some(entry) = state.capture.sessions.get_mut(&session.id()) else {
                return;
            };
            let live_frame = entry
                .frame
                .as_ref()
                .is_some_and(|id| state.capture.frames.contains_key(id));
            if live_frame {
                session.post_error(
                    ext_image_copy_capture_session_v1::Error::DuplicateFrame,
                    "create_frame sent before destroying the previous frame",
                );
                return;
            }
            entry.frame = Some(frame.id());
            state.capture.frames.insert(
                frame.id(),
                FrameEntry {
                    resource: frame,
                    session: session.id(),
                    requests: FrameRequests::default(),
                    buffer: None,
                },
            );
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtImageCopyCaptureSessionV1,
        (): &(),
    ) {
        let _ = state.capture.sessions.remove(&resource.id());
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        frame: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let Some(entry) = state.capture.frames.get_mut(&frame.id()) else {
            return;
        };
        let outcome = match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                entry.requests.attach_buffer().map(|()| {
                    entry.buffer = Some(buffer);
                })
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => entry.requests.damage_buffer(x, y, width, height),
            ext_image_copy_capture_frame_v1::Request::Capture => {
                entry.requests.capture().map(|()| {
                    state.capture.pending.push(frame.id());
                })
            }
            _ => Ok(()),
        };
        if let Err(err) = outcome {
            post_frame_error(frame, err);
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtImageCopyCaptureFrameV1,
        (): &(),
    ) {
        let id = resource.id();
        let _ = state.capture.frames.remove(&id);
        state.capture.pending.retain(|p| *p != id);
    }
}

impl GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, CaptureGlobal> for HeadlessWaylandState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        _global_data: &CaptureGlobal,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &CaptureGlobal) -> bool {
        client_is_capture_trusted(&client)
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _manager: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_output_image_capture_source_manager_v1::Request::CreateSource {
            source,
            output,
        } = request
        {
            let target = state.output.owns(&output).then_some(CaptureTarget::Output);
            let _ = data_init.init(source, CaptureSourceData(target));
        }
    }
}

impl GlobalDispatch<ExtForeignToplevelImageCaptureSourceManagerV1, CaptureGlobal>
    for HeadlessWaylandState
{
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelImageCaptureSourceManagerV1>,
        _global_data: &CaptureGlobal,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &CaptureGlobal) -> bool {
        client_is_capture_trusted(&client)
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for HeadlessWaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _manager: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: ext_foreign_toplevel_image_capture_source_manager_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_foreign_toplevel_image_capture_source_manager_v1::Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            let target = toplevel_handle
                .data::<ToplevelHandleData>()
                .map(|d| CaptureTarget::Window(d.window_id));
            let _ = data_init.init(source, CaptureSourceData(target));
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, CaptureSourceData> for HeadlessWaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _source: &ExtImageCaptureSourceV1,
        _request: ext_image_capture_source_v1::Request,
        _data: &CaptureSourceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<ExtForeignToplevelListV1, CaptureGlobal> for HeadlessWaylandState {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelListV1>,
        _global_data: &CaptureGlobal,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let list = data_init.init(resource, ());
        let ids: Vec<u64> = state.capture.published.keys().copied().collect();
        for id in ids {
            if let Some(mut published) = state.capture.published.remove(&id) {
                state.announce_toplevel(&list, id, &mut published);
                state.capture.published.insert(id, published);
            }
        }
        state.capture.lists.push(list);
        // A first binder must see the windows that already exist, without waiting for a pump.
        let allowed = toplevel_list_allowed(state.core.privacy_gate(), state.session_locked);
        state.sync_toplevel_list(allowed);
    }

    fn can_view(client: Client, _global_data: &CaptureGlobal) -> bool {
        client_is_capture_trusted(&client)
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        list: &ExtForeignToplevelListV1,
        request: ext_foreign_toplevel_list_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, ext_foreign_toplevel_list_v1::Request::Stop) {
            state.capture.lists.retain(|l| l != list);
            list.finished();
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtForeignToplevelListV1,
        (): &(),
    ) {
        state.capture.lists.retain(|l| l != resource);
    }
}

impl Dispatch<ExtForeignToplevelHandleV1, ToplevelHandleData> for HeadlessWaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _handle: &ExtForeignToplevelHandleV1,
        _request: ext_foreign_toplevel_handle_v1::Request,
        _data: &ToplevelHandleData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ExtForeignToplevelHandleV1,
        _data: &ToplevelHandleData,
    ) {
        for published in state.capture.published.values_mut() {
            published.handles.retain(|h| h != resource);
        }
    }
}
