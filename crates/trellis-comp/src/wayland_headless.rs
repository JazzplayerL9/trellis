//! Headless Smithay Wayland display server for isolated sandbox self-testing and off-screen
//! verification.
//!
//! Inspired by Niri's unified virtual-output pathway and Hyprland's `HEADLESS-0` fallback
//! (see `docs/RESEARCH_COMPOSITOR.md`), this module boots a real Wayland display server
//! inside a caller-specified `runtime_dir` (for example `/tmp/trellis-test-XXXX`) so real
//! Wayland clients can connect, negotiate `ServerSide` decorations, map `xdg_toplevel` and
//! `wlr-layer-shell` surfaces, and receive exact `dwl` tiled geometry from
//! [`crate::CompositorCore`]—without ever touching the host user's live desktop session.

use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle, Resource};
use smithay::utils::{Point, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
    SurfaceAttributes, with_states,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, Layer, LayerSurface, LayerSurfaceCachedState, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState, with_buffer_contents};
use smithay::{
    delegate_compositor, delegate_layer_shell, delegate_output, delegate_seat,
    delegate_session_lock, delegate_shm, delegate_xdg_decoration, delegate_xdg_shell,
};
use thiserror::Error;
use tracing::{debug, info};
use trellis_proto::config::RgbaColor;
use trellis_proto::{ProtoError, Rect, TrellisConfig, WmState};

use crate::actions::{ActionOutcome, KeyModifiers, KeySymbol, resolve_keybind};
use crate::rules::WindowKind;
use crate::workspace::{CompositorCore, NewWindowSpec, OutputInsets};

/// Default virtual output name matching Hyprland's headless convention.
pub const DEFAULT_HEADLESS_OUTPUT: &str = "HEADLESS-0";

/// Errors produced when starting or pumping the headless Wayland server.
#[derive(Debug, Error)]
pub enum HeadlessError {
    /// I/O error creating the isolated socket directory or binding the Wayland socket.
    #[error("headless Wayland I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Configuration/rule compilation error from `trellis-proto`.
    #[error(transparent)]
    Proto(#[from] ProtoError),

    /// Wayland display backend initialization error.
    #[error("failed to initialize Wayland display server: {0}")]
    WaylandInit(String),
}

/// Per-client state stored by Smithay for each connected Wayland client.
#[derive(Debug, Default)]
pub struct TrellisClientData {
    compositor_state: CompositorClientState,
}

impl ClientData for TrellisClientData {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// RGBA8 pixel snapshot captured from a committed client `wl_shm` buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedShmBuffer {
    /// Width of the committed buffer in pixels.
    pub width: u32,
    /// Height of the committed buffer in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

impl CapturedShmBuffer {
    /// Samples the pixel at `(x, y)` if inside buffer bounds.
    #[must_use]
    pub fn get_pixel(&self, x: u32, y: u32) -> Option<RgbaColor> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = usize::try_from(y)
            .ok()?
            .saturating_mul(usize::try_from(self.width).ok()?)
            .saturating_add(usize::try_from(x).ok()?)
            .saturating_mul(4);
        Some(RgbaColor {
            r: *self.rgba.get(idx)?,
            g: *self.rgba.get(idx + 1)?,
            b: *self.rgba.get(idx + 2)?,
            a: *self.rgba.get(idx + 3)?,
        })
    }
}

struct TrackedToplevel {
    window_id: u64,
    surface: ToplevelSurface,
}

/// Smithay compositor state bridging real Wayland protocol handlers onto [`CompositorCore`].
pub struct HeadlessWaylandState {
    /// Pure-Rust `dwl` tiling core.
    pub core: CompositorCore,
    compositor_state: CompositorState,
    shm_state: ShmState,
    seat_state: SeatState<Self>,
    _seat: Seat<Self>,
    _output_manager_state: OutputManagerState,
    xdg_shell_state: XdgShellState,
    _xdg_decoration_state: XdgDecorationState,
    layer_shell_state: WlrLayerShellState,
    session_lock_state: SessionLockManagerState,
    /// Virtual `HEADLESS-0` output handle kept alive for clients.
    _output: Output,
    output_size: (u32, u32),
    /// Maps Wayland surface object protocol IDs to tracked toplevels.
    toplevels: HashMap<u32, TrackedToplevel>,
    /// Tracks active `wlr-layer-shell` surfaces for verification and exclusive-zone calculation.
    layer_surfaces: Vec<LayerSurface>,
    /// Active `ext-session-lock-v1` lock surfaces while the session is locked.
    lock_surfaces: Vec<LockSurface>,
    /// Whether an `ext-session-lock-v1` lock is currently active (fail-closed until unlock).
    session_locked: bool,
    /// Whether at least one lock surface has committed a frame during the active lock.
    lock_surface_committed: bool,
    /// Most recently committed `wl_shm` pixel snapshots keyed by Wayland surface protocol ID.
    shm_buffers: HashMap<u32, CapturedShmBuffer>,
}

impl HeadlessWaylandState {
    fn new(
        dh: &DisplayHandle,
        config: TrellisConfig,
        output_width: u32,
        output_height: u32,
    ) -> Result<Self, HeadlessError> {
        let mut core = CompositorCore::new(config)?;
        core.connect_output(
            DEFAULT_HEADLESS_OUTPUT,
            Rect {
                x: 0,
                y: 0,
                width: output_width,
                height: output_height,
            },
        );

        let compositor_state = CompositorState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, vec![]);
        let mut seat_state = SeatState::new();
        let seat = seat_state.new_wl_seat(dh, "seat0");
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(dh, |_client| true);

        let output = Output::new(
            DEFAULT_HEADLESS_OUTPUT.to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Trellis".to_owned(),
                model: "Headless Virtual Output".to_owned(),
            },
        );
        let mode = OutputMode {
            size: (
                i32::try_from(output_width).unwrap_or(1920),
                i32::try_from(output_height).unwrap_or(1080),
            )
                .into(),
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            None,
            Some(Point::from((0, 0))),
        );
        output.set_preferred(mode);
        let _global = output.create_global::<Self>(dh);

        Ok(Self {
            core,
            compositor_state,
            shm_state,
            seat_state,
            _seat: seat,
            _output_manager_state: output_manager_state,
            xdg_shell_state,
            _xdg_decoration_state: xdg_decoration_state,
            layer_shell_state,
            session_lock_state,
            _output: output,
            output_size: (output_width, output_height),
            toplevels: HashMap::new(),
            layer_surfaces: Vec::new(),
            lock_surfaces: Vec::new(),
            session_locked: false,
            lock_surface_committed: false,
            shm_buffers: HashMap::new(),
        })
    }

    /// Pushes every tiled/floating window's authoritative [`Rect`] from [`CompositorCore`]
    /// back to its Wayland `xdg_toplevel` via `send_configure`.
    fn push_all_toplevel_configures(&self) {
        let wm = self.core.export_wm_state();
        for tracked in self.toplevels.values() {
            if let Some(summary) = wm.windows.iter().find(|w| w.id == tracked.window_id) {
                let w = i32::try_from(summary.geometry.width).unwrap_or(0);
                let h = i32::try_from(summary.geometry.height).unwrap_or(0);
                tracked.surface.with_pending_state(|state| {
                    state.size = Some(Size::from((w, h)));
                });
                tracked.surface.send_configure();
            }
        }
    }

    /// Returns the number of currently mapped `wlr-layer-shell` surfaces.
    #[must_use]
    pub const fn layer_surface_count(&self) -> usize {
        self.layer_surfaces.len()
    }

    /// Returns `true` if `ext-session-lock-v1` is currently locking the session.
    #[must_use]
    pub const fn is_session_locked(&self) -> bool {
        self.session_locked
    }

    /// Returns `true` if an active `ext-session-lock-v1` lock surface has committed a frame.
    #[must_use]
    pub const fn is_lock_surface_committed(&self) -> bool {
        self.lock_surface_committed
    }

    /// Returns the number of active `ext-session-lock-v1` lock surfaces.
    #[must_use]
    pub const fn lock_surface_count(&self) -> usize {
        self.lock_surfaces.len()
    }

    /// Returns the latest committed `wl_shm` pixel snapshot from any mapped `wlr-layer-shell`
    /// surface (for example `trellis-shell --layer-shell`), if one has committed a buffer.
    #[must_use]
    pub fn latest_layer_shm_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.layer_surfaces
            .iter()
            .rev()
            .find_map(|ls| self.shm_buffers.get(&ls.wl_surface().id().protocol_id()))
    }

    /// Returns the current virtual output size `(width, height)`.
    #[must_use]
    pub const fn output_size(&self) -> (u32, u32) {
        self.output_size
    }

    /// Resizes the virtual output geometry and pushes updated tiled configures to all clients.
    pub fn resize_output(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || self.output_size == (width, height) {
            return;
        }
        self.output_size = (width, height);
        self.core.connect_output(
            DEFAULT_HEADLESS_OUTPUT,
            Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
        );
        self.recompute_layer_insets();
    }

    /// Blits committed `wl_shm` buffers from mapped toplevels and `wlr-layer-shell` surfaces
    /// onto `fb` (used by `--nested` so live Wayland apps & `trellis-shell` appear visually).
    pub fn composite_shm_overlays(&self, fb: &mut crate::headless_render::Framebuffer) {
        if self.session_locked {
            // Fail-closed: never composite normal toplevel buffers while session is locked!
            if let Some(lock_buf) = self
                .lock_surfaces
                .iter()
                .rev()
                .find_map(|ls| self.shm_buffers.get(&ls.wl_surface().id().protocol_id()))
            {
                fb.blit_rgba(0, 0, lock_buf.width, lock_buf.height, &lock_buf.rgba);
            }
            return;
        }

        let wm = self.core.export_wm_state();
        for (proto_id, tracked) in &self.toplevels {
            let Some(buf) = self.shm_buffers.get(proto_id) else {
                continue;
            };
            if let Some(summary) = wm.windows.iter().find(|w| w.id == tracked.window_id) {
                fb.blit_rgba(
                    summary.geometry.x,
                    summary.geometry.y,
                    buf.width,
                    buf.height,
                    &buf.rgba,
                );
            }
        }

        if let Some(bar_buf) = self.latest_layer_shm_buffer() {
            fb.blit_rgba(0, 0, bar_buf.width, bar_buf.height, &bar_buf.rgba);
        }
    }

    fn recompute_layer_insets(&mut self) {
        if self.layer_surfaces.is_empty() {
            self.core.set_output_insets(DEFAULT_HEADLESS_OUTPUT, None);
            self.push_all_toplevel_configures();
            return;
        }

        let mut insets = OutputInsets::default();
        for ls in &self.layer_surfaces {
            let (anchor, zone) = with_states(ls.wl_surface(), |states| {
                let mut guard = states.cached_state.get::<LayerSurfaceCachedState>();
                let current = guard.current();
                let res = (current.anchor, current.exclusive_zone);
                drop(guard);
                res
            });
            if let ExclusiveZone::Exclusive(px) = zone {
                if anchor.contains(Anchor::TOP) && !anchor.contains(Anchor::BOTTOM) {
                    insets.top = insets.top.saturating_add(px);
                } else if anchor.contains(Anchor::BOTTOM) && !anchor.contains(Anchor::TOP) {
                    insets.bottom = insets.bottom.saturating_add(px);
                } else if anchor.contains(Anchor::LEFT) && !anchor.contains(Anchor::RIGHT) {
                    insets.left = insets.left.saturating_add(px);
                } else if anchor.contains(Anchor::RIGHT) && !anchor.contains(Anchor::LEFT) {
                    insets.right = insets.right.saturating_add(px);
                }
            }
        }

        self.core
            .set_output_insets(DEFAULT_HEADLESS_OUTPUT, Some(insets));
        self.push_all_toplevel_configures();
    }
}

fn capture_shm_buffer(buffer: &WlBuffer) -> Option<CapturedShmBuffer> {
    with_buffer_contents(buffer, |ptr, pool_len, data| {
        let width = usize::try_from(data.width).ok()?;
        let height = usize::try_from(data.height).ok()?;
        let stride = usize::try_from(data.stride).ok()?;
        let offset = usize::try_from(data.offset).ok()?;

        if width == 0 || height == 0 || stride < width.saturating_mul(4) {
            return None;
        }
        let required_end = offset
            .checked_add(stride.checked_mul(height.saturating_sub(1))?)?
            .checked_add(width.checked_mul(4)?)?;
        if required_end > pool_len {
            return None;
        }

        let opaque_xrgb = match data.format {
            wl_shm::Format::Xrgb8888 => true,
            wl_shm::Format::Argb8888 => false,
            _ => return None,
        };

        let mut rgba = Vec::with_capacity(width.saturating_mul(height).saturating_mul(4));
        for row in 0..height {
            let row_start = offset + row * stride;
            for col in 0..width {
                let px_off = row_start + col * 4;
                // SAFETY: `required_end <= pool_len` was checked above, and we use volatile
                // byte reads so concurrent client SHM mutations cannot create UB from `&[u8]`.
                let (b, g, r, a) = unsafe {
                    (
                        std::ptr::read_volatile(ptr.add(px_off)),
                        std::ptr::read_volatile(ptr.add(px_off + 1)),
                        std::ptr::read_volatile(ptr.add(px_off + 2)),
                        if opaque_xrgb {
                            255
                        } else {
                            std::ptr::read_volatile(ptr.add(px_off + 3))
                        },
                    )
                };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }

        Some(CapturedShmBuffer {
            width: u32::try_from(width).ok()?,
            height: u32::try_from(height).ok()?,
            rgba,
        })
    })
    .ok()
    .flatten()
}

impl BufferHandler for HeadlessWaylandState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for HeadlessWaylandState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl OutputHandler for HeadlessWaylandState {}

impl CompositorHandler for HeadlessWaylandState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        client
            .get_data::<TrellisClientData>()
            .map_or_else(|| unreachable!("every client inserts TrellisClientData"), |d| &d.compositor_state)
    }

    fn commit(&mut self, surface: &WlSurface) {
        let proto_id = surface.id().protocol_id();
        debug!(surface_id = proto_id, "wl_surface commit");

        let attached_buffer = with_states(surface, |states| {
            let mut attrs = states.cached_state.get::<SurfaceAttributes>();
            attrs.current().buffer.take()
        });

        match attached_buffer {
            Some(BufferAssignment::NewBuffer(buf)) => {
                if let Some(captured) = capture_shm_buffer(&buf) {
                    self.shm_buffers.insert(proto_id, captured);
                }
                buf.release();
            }
            Some(BufferAssignment::Removed) => {
                let _ = self.shm_buffers.remove(&proto_id);
            }
            None => {}
        }

        // Recompute layer-shell configure & exclusive zones if this surface is a tracked layer surface.
        if let Some(ls) = self
            .layer_surfaces
            .iter()
            .find(|ls| ls.wl_surface().id().protocol_id() == proto_id)
            .cloned()
        {
            let requested_h = with_states(ls.wl_surface(), |states| {
                let mut guard = states.cached_state.get::<LayerSurfaceCachedState>();
                let h = guard.current().size.h;
                drop(guard);
                h
            });
            let bar_h = if requested_h > 0 { requested_h } else { 28 };
            let out_w = i32::try_from(self.output_size.0).unwrap_or(1920);
            let target_size = Size::from((out_w, bar_h));
            let needs_configure = ls.with_pending_state(|s| {
                let changed = s.size != Some(target_size);
                s.size = Some(target_size);
                changed
            });
            if needs_configure {
                ls.send_configure();
            }
            self.recompute_layer_insets();
        }

        if self.session_locked
            && self
                .lock_surfaces
                .iter()
                .any(|ls| ls.wl_surface().id().protocol_id() == proto_id)
        {
            self.lock_surface_committed = true;
        }
    }
}

impl XdgShellHandler for HeadlessWaylandState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let proto_id = surface.wl_surface().id().protocol_id();
        let window_id = self.core.map_window(NewWindowSpec {
            app_id: String::new(),
            title: String::new(),
            initial_size: (640, 480),
            kind: WindowKind::Normal,
            parent_terminal_id: None,
        });
        self.toplevels
            .insert(proto_id, TrackedToplevel { window_id, surface });
        self.push_all_toplevel_configures();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        let _ = surface.send_configure();
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        _positioner: PositionerState,
        token: u32,
    ) {
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let proto_id = surface.wl_surface().id().protocol_id();
        if let Some(removed) = self.toplevels.remove(&proto_id) {
            self.core.unmap_window(removed.window_id);
            self.push_all_toplevel_configures();
        }
    }
}

impl XdgDecorationHandler for HeadlessWaylandState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // Enforce Server-Side Decorations (KDE KWin / dwl model).
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        // Trellis compositor policy always prefers ServerSide borders for tiling consistency.
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }
}

impl WlrLayerShellHandler for HeadlessWaylandState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        _output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        // Per the wlr-layer-shell-v1 specification, wait for the client's initial `commit()`
        // (after `set_anchor`, `set_size`, and `set_exclusive_zone`) before sending configure.
        debug!(%namespace, "registered wlr-layer-shell surface (awaiting initial commit)");
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        let proto_id = surface.wl_surface().id().protocol_id();
        let _ = self.shm_buffers.remove(&proto_id);
        self.layer_surfaces.retain(|s| s != &surface);
        self.recompute_layer_insets();
    }
}

impl SeatHandler for HeadlessWaylandState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }
}

impl SessionLockHandler for HeadlessWaylandState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // Engage compositor-authoritative screen-lock Privacy Blackout BEFORE confirming lock.
        let _ = self.core.privacy_gate_mut().set_screen_locked(true);
        self.session_locked = true;
        self.lock_surface_committed = false;
        confirmation.lock();
        info!("ext-session-lock-v1 engaged (Privacy Blackout active)");
    }

    fn unlock(&mut self) {
        self.session_locked = false;
        self.lock_surface_committed = false;
        self.lock_surfaces.clear();
        // Clears only the ScreenLock trigger; any independent UserHotkey blackout & clipboard
        // mask remain strictly preserved inside PrivacyGate.
        let _ = self.core.privacy_gate_mut().set_screen_locked(false);
        info!("ext-session-lock-v1 unlocked");
    }

    fn new_surface(&mut self, surface: LockSurface, _output: WlOutput) {
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((self.output_size.0, self.output_size.1)));
        });
        surface.send_configure();
        self.lock_surfaces.push(surface);
    }
}

delegate_compositor!(HeadlessWaylandState);
delegate_shm!(HeadlessWaylandState);
delegate_seat!(HeadlessWaylandState);
delegate_output!(HeadlessWaylandState);
delegate_xdg_shell!(HeadlessWaylandState);
delegate_xdg_decoration!(HeadlessWaylandState);
delegate_layer_shell!(HeadlessWaylandState);
delegate_session_lock!(HeadlessWaylandState);

/// Self-contained isolated Wayland compositor instance bound to a dedicated Unix socket.
///
/// Designed for automated integration tests, AI self-testing, and off-screen `trellis-craft`
/// app verification without ever touching the host user's desktop session.
pub struct HeadlessWaylandServer {
    display: Display<HeadlessWaylandState>,
    state: HeadlessWaylandState,
    listener: UnixListener,
    socket_name: String,
    socket_path: PathBuf,
}

impl HeadlessWaylandServer {
    /// Starts a new isolated Wayland display server listening at `runtime_dir/socket_name`.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if socket setup fails or [`HeadlessError::Proto`] if
    /// `config` contains invalid rules.
    pub fn bind_in_dir(
        runtime_dir: &Path,
        socket_name: &str,
        config: TrellisConfig,
        output_width: u32,
        output_height: u32,
    ) -> Result<Self, HeadlessError> {
        std::fs::create_dir_all(runtime_dir)?;
        let socket_path = runtime_dir.join(socket_name);
        if socket_path.exists() {
            std::fs::remove_file(&socket_path)?;
        }

        let listener = UnixListener::bind(&socket_path)?;
        listener.set_nonblocking(true)?;

        let display: Display<HeadlessWaylandState> =
            Display::new().map_err(|err| HeadlessError::WaylandInit(err.to_string()))?;
        let dh = display.handle();
        let state = HeadlessWaylandState::new(&dh, config, output_width, output_height)?;

        info!(
            socket = %socket_path.display(),
            output_width,
            output_height,
            "started isolated headless Smithay Wayland server"
        );

        Ok(Self {
            display,
            state,
            listener,
            socket_name: socket_name.to_owned(),
            socket_path,
        })
    }

    /// Returns the Wayland socket filename suitable for `WAYLAND_DISPLAY`.
    #[must_use]
    pub fn socket_name(&self) -> &str {
        &self.socket_name
    }

    /// Returns the full filesystem path to the bound Wayland Unix socket.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns a reference to the underlying [`HeadlessWaylandState`].
    #[must_use]
    pub const fn state(&self) -> &HeadlessWaylandState {
        &self.state
    }

    /// Returns a mutable reference to the underlying [`HeadlessWaylandState`].
    #[must_use]
    pub const fn state_mut(&mut self) -> &mut HeadlessWaylandState {
        &mut self.state
    }

    /// Exports the current [`WmState`] snapshot.
    #[must_use]
    pub fn wm_state(&self) -> WmState {
        self.state.core.export_wm_state()
    }

    /// Simulates a compositor keybind chord (`mods + key`) on the live headless compositor,
    /// dispatching any resulting Wayland `configure` or `xdg_toplevel::close` events to
    /// connected clients immediately.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland client events fails.
    pub fn simulate_key(
        &mut self,
        mods: KeyModifiers,
        key: KeySymbol,
    ) -> Result<Option<ActionOutcome>, HeadlessError> {
        let Some(action) = resolve_keybind(mods, key) else {
            return Ok(None);
        };
        let outcome = self.state.core.execute_action(action);
        match outcome {
            ActionOutcome::RelayoutRequired => {
                self.state.push_all_toplevel_configures();
            }
            ActionOutcome::CloseWindowRequested(target_id) => {
                if let Some(tracked) = self
                    .state
                    .toplevels
                    .values()
                    .find(|t| t.window_id == target_id)
                {
                    tracked.surface.send_close();
                }
            }
            ActionOutcome::PrivacyChanged(_)
            | ActionOutcome::ShellSignal(_)
            | ActionOutcome::ExitRequested
            | ActionOutcome::NoOp => {}
        }
        self.display.flush_clients()?;
        Ok(Some(outcome))
    }

    /// Accepts any pending Wayland client connections, dispatches incoming Wayland protocol
    /// requests, and flushes outgoing events back to clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if Wayland socket dispatch or flush fails.
    pub fn pump_once(&mut self) -> Result<(), HeadlessError> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = self
                        .display
                        .handle()
                        .insert_client(stream, Arc::new(TrellisClientData::default()))?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => return Err(HeadlessError::Io(err)),
            }
        }
        let _ = self.display.dispatch_clients(&mut self.state)?;
        self.display.flush_clients()?;
        Ok(())
    }

    /// Pumps the headless Wayland server until `stop` returns `true`, sleeping `poll_interval`
    /// between iterations.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if Wayland dispatch fails.
    pub fn run_until<F: Fn(&HeadlessWaylandState) -> bool>(
        &mut self,
        poll_interval: Duration,
        stop: F,
    ) -> Result<(), HeadlessError> {
        while !stop(&self.state) {
            self.pump_once()?;
            std::thread::sleep(poll_interval);
        }
        Ok(())
    }
}

impl Drop for HeadlessWaylandServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
