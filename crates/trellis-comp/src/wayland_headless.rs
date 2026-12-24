//! Headless Smithay Wayland display server for isolated sandbox self-testing and off-screen
//! verification.
//!
//! Inspired by Niri's unified virtual-output pathway and Hyprland's `HEADLESS-0` fallback
//! (see `docs/RESEARCH_COMPOSITOR.md`), this module boots a real Wayland display server
//! inside a caller-specified `runtime_dir` (for example `/tmp/trellis-test-XXXX`) so real
//! Wayland clients can connect, negotiate `ServerSide` decorations, map `xdg_toplevel` and
//! `wlr-layer-shell` surfaces, and receive exact `dwl` tiled geometry from
//! [`crate::CompositorCore`]—without ever touching the host user's live desktop session.
//!
//! # Mapping toplevels at their initial commit
//! An `xdg_toplevel` joins the layout at its initial commit, not at `get_toplevel`, so
//! window rules see its `app_id` and a rule-floated window (the `Super+N` note, the launcher)
//! never takes a tile for an instant. Mapping earlier resized every tiled neighbour twice per
//! popup, which terminals forwarded to their programs as two `SIGWINCH`s (flicker, lag, and
//! terminal UIs losing the content behind the popup). Research (`dwl`, niri) is recorded on
//! `HeadlessWaylandState::map_toplevel_on_initial_commit` and in `ATTRIBUTION.md`.
//!
//! # Layout transactions
//! A relayout that resizes tiled windows does not reach the screen until every resized window
//! has answered its `configure` (or 200 ms pass): until then each one is drawn at its previous
//! geometry with its previous buffer, and a tiled window that closed keeps its last frame in
//! its tile. Decisions live in [`crate::transaction`]; the Wayland side (saved buffers, closed
//! window snapshots, the presented layout every frame is drawn from) is the `layout_txn`
//! submodule.

use std::collections::HashMap;
use std::os::unix::io::OwnedFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Format as DrmFormat};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::input::keyboard::{FilterResult, KeyboardHandle, XkbConfig};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale as OutputScale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_protocols::ext::idle_notify::v1::server::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
};
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Buffer as BufferCoord, Logical, Physical, Point, Rectangle, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, send_surface_state,
    with_states, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::{
    DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier, get_dmabuf,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    clear_data_device_selection, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_focus, set_data_device_selection,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::session_lock::{
    LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
};
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface, LayerSurfaceCachedState, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::desktop::{PopupKind, PopupManager};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    XdgPopupSurfaceData,
    PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface, XdgShellHandler,
    XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState, with_buffer_contents};
use smithay::wayland::viewporter::{ViewportCachedState, ViewporterState};
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Wm, XWaylandClientData};
use smithay::{
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_layer_shell,
    delegate_output, delegate_seat, delegate_session_lock, delegate_shm, delegate_viewporter,
    delegate_xdg_decoration, delegate_xdg_shell, delegate_xwayland_shell,
};
use thiserror::Error;
use tracing::{debug, info, warn};
use trellis_proto::config::{BarEdge, RgbaColor};
use trellis_proto::{ProtoError, Rect, TrellisConfig, WmState};

use crate::actions::{ActionOutcome, KeyModifiers, KeySymbol, NOTE_POPUP_APP_ID, resolve_keybind};
use crate::headless_render::hit_test_bar_tag;
use crate::reload::{
    ReloadCheckpoint, SavedGuiApp, SavedTerminal, resolve_client_cmdline, resolve_client_cwd,
    resolve_direct_cwd,
};
use crate::rules::WindowKind;
use crate::tags::TagMask;
use crate::transaction::{LayoutTransactions, ReadyWhen};
use crate::workspace::{CompositorCore, NewWindowSpec, OutputInsets};
use crate::xwayland_bridge::{TrackedX11Window, XWaylandRuntime, spawn_xwayland_runtime};

mod ai_windows;
mod capture_protocol;
mod chat_panel;
mod idle_inhibit;
mod layer_shell;
mod layout_txn;

pub use capture_protocol::{
    CaptureGlobal, CaptureLayer, CaptureObjectCounts, CaptureRenderError, CaptureSourceData,
    CaptureTarget, PendingCapture, ToplevelHandleData, WindowCaptureScene,
};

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
    /// Set only for clients accepted on the trusted capture socket
    /// ([`HeadlessWaylandServer::enable_capture_socket`]); the capture globals' `can_view`
    /// filters check it. It is fixed when the connection is accepted and never changes.
    capture_trusted: bool,
}

impl TrellisClientData {
    /// Client data for a connection accepted on the trusted capture socket.
    fn capture_trusted() -> Self {
        Self {
            capture_trusted: true,
            ..Self::default()
        }
    }
}

impl ClientData for TrellisClientData {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// RGBA8 pixel snapshot captured from a committed client `wl_shm` buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedShmBuffer {
    /// Width of the committed buffer in physical buffer pixels.
    pub width: u32,
    /// Height of the committed buffer in physical buffer pixels.
    pub height: u32,
    /// `wl_surface.set_buffer_scale` reported by the client (`1` by default, `2` for `HiDPI` Retina).
    pub buffer_scale: u32,
    /// Monotonic revision stamped on every capture so GPU texture caches upload only on change.
    pub revision: u64,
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

/// Live GPU-backed `zwp_linux_dmabuf_v1` buffer committed to a Wayland surface.
#[derive(Debug, Clone)]
pub struct CommittedDmabuf {
    /// Underlying Linux DMA-BUF handle imported zero-copy by `GlesRenderer`.
    pub dmabuf: Dmabuf,
    /// Kept alive until superseded and finished rendering, then released via `WlBuffer::release`.
    buffer: WlBuffer,
    /// `wl_surface.set_buffer_scale` reported by the client (`1` by default, `2` for `HiDPI`).
    pub buffer_scale: u32,
}

/// Positioned GPU `dmabuf` surface ready for zero-copy GLES scanout compositing.
#[derive(Debug, Clone)]
pub struct DmabufSurfacePlacement {
    /// Underlying Linux DMA-BUF handle.
    pub dmabuf: Dmabuf,
    /// Optional `wp_viewporter` source crop rectangle in buffer pixel coordinates.
    pub src_rect: Option<Rectangle<f64, BufferCoord>>,
    /// Destination physical X coordinate on the output.
    pub phys_x: i32,
    /// Destination physical Y coordinate on the output.
    pub phys_y: i32,
    /// Destination physical width in output pixels.
    pub phys_w: u32,
    /// Destination physical height in output pixels.
    pub phys_h: u32,
    /// Owning window's physical clip bounds so oversized surfaces never spill outside their tile.
    pub clip_rect: Rectangle<i32, Physical>,
}

/// Physical rectangle and RGBA color for a window focus border drawn on top of GPU surfaces.
#[derive(Debug, Clone, Copy)]
pub struct WindowBorderOverlay {
    /// Physical window bounds `(x, y, width, height)`.
    pub rect: Rect,
    /// Physical border thickness in pixels (`border_px * output_scale`).
    pub thickness: u32,
    /// Border color (`border_focused`, `border_unfocused`, or `urgent`).
    pub color: RgbaColor,
}

/// Positioned `wl_shm` surface rendered via the per-surface GPU texture cache.
#[derive(Debug, Clone)]
pub struct FloatingShmPlacement<'a> {
    /// Owning Wayland surface ID (cache key for per-surface GPU texture reuse).
    pub surface_id: ObjectId,
    /// Committed client `wl_shm` pixel snapshot.
    pub buffer: &'a CapturedShmBuffer,
    /// Destination physical X coordinate on the output.
    pub phys_x: i32,
    /// Destination physical Y coordinate on the output.
    pub phys_y: i32,
    /// Destination physical width in output pixels.
    pub phys_w: u32,
    /// Destination physical height in output pixels.
    pub phys_h: u32,
    /// Owning window's physical clip bounds.
    pub clip_rect: Rectangle<i32, Physical>,
}

/// Visible `wl_shm` client surfaces grouped by paint layer.
///
/// Allows `gles_composite` to upload each surface into a per-surface GPU texture cache once
/// per commit instead of rebuilding the full-screen CPU base framebuffer.
#[derive(Debug, Default)]
pub struct ShmScenePlacements<'a> {
    /// Tiled `wl_shm` windows (Wayland + X11), or the lock surface while session-locked.
    pub tiled: Vec<FloatingShmPlacement<'a>>,
    /// Focus borders for tiled `wl_shm` windows.
    pub tiled_borders: Vec<WindowBorderOverlay>,
    /// Top-level `wlr-layer-shell` bar (`trellis-shell`), if mapped and unlocked.
    pub layer_bar: Option<FloatingShmPlacement<'a>>,
    /// Floating `wl_shm` windows, `xdg_popup` menus, and X11 override-redirect menus.
    pub floating: Vec<FloatingShmPlacement<'a>>,
    /// Focus borders for floating `wl_shm` windows.
    pub floating_borders: Vec<WindowBorderOverlay>,
}

struct TrackedToplevel {
    window_id: u64,
    surface: ToplevelSurface,
    restored: bool,
}

#[derive(Debug, Clone, Copy)]
struct PendingRestore {
    slot_index: usize,
    tag_mask: u16,
    floating: bool,
    focused: bool,
    has_focused_peer: bool,
}

#[derive(Debug, Clone)]
struct PendingAppRestore {
    app_id_lower: String,
    restore: PendingRestore,
    expires_at: Instant,
}

/// Smithay compositor state bridging real Wayland protocol handlers onto [`CompositorCore`].
pub struct HeadlessWaylandState {
    /// Pure-Rust `dwl` tiling core.
    pub core: CompositorCore,
    display_handle: DisplayHandle,
    compositor_state: CompositorState,
    shm_state: ShmState,
    dmabuf_state: DmabufState,
    dmabuf_global: Option<DmabufGlobal>,
    _viewporter_state: ViewporterState,
    data_device_state: DataDeviceState,
    seat_state: SeatState<Self>,
    seat: Seat<Self>,
    keyboard: KeyboardHandle<Self>,
    pointer: PointerHandle<Self>,
    _output_manager_state: OutputManagerState,
    xdg_shell_state: XdgShellState,
    _xdg_decoration_state: XdgDecorationState,
    layer_shell_state: WlrLayerShellState,
    session_lock_state: SessionLockManagerState,
    pub(crate) xwayland_shell_state: XWaylandShellState,
    /// Embedded X11 window manager. **Invariant:** once set it is never cleared (only
    /// replaced), because Smithay keeps the `X11Wm` event source registered after the WM is
    /// dropped and would then call `XwmHandler::xwm_state` with nothing to return.
    pub(crate) xwm: Option<X11Wm>,
    pub(crate) x11_display: Option<String>,
    /// Bounded queue of Wayland-client paste requests targeting an X11 clipboard owner,
    /// drained on the `XWayland` calloop thread inside [`crate::XWaylandRuntime::dispatch`]
    /// so [`HeadlessWaylandState`] stays `Send`.
    pub(crate) pending_x11_selection_sends: Vec<(SelectionTarget, String, OwnedFd)>,
    /// Virtual `HEADLESS-0` output handle kept alive for clients.
    pub(crate) output: Output,
    /// Logical output dimensions `(width, height)` (`physical / output_scale`).
    output_size: (u32, u32),
    /// Integer `HiDPI` output scale (`1` for standard displays, `2` for 3000×2000/4K `HiDPI`).
    output_scale: u32,
    /// Current logical pointer coordinates `(x, y)` clamped to the output bounds.
    pointer_pos: (f64, f64),
    /// Monotonic Wayland event serial counter.
    next_serial: u32,
    /// Compositor start instant for `wl_callback::done` frame timestamps.
    start_time: Instant,
    /// Set whenever a client commits a new surface buffer or maps/unmaps a window.
    pub(crate) surface_dirty: bool,
    /// Redraws that do NOT need the CPU base frame rebuilt (GPU buffer commits, cursor moves).
    redraw_hints: RedrawHints,
    /// Starter placeholder window IDs removed automatically once a real Wayland client maps.
    placeholder_ids: Vec<u64>,
    /// Maps globally unique Wayland surface [`ObjectId`]s to tracked toplevels.
    toplevels: HashMap<ObjectId, TrackedToplevel>,
    /// `xdg_toplevel`s created but not yet initially committed, so not yet in the layout.
    ///
    /// Window rules need the `app_id`, which clients send after `get_toplevel` and before their
    /// initial commit. Mapping at `get_toplevel` tiled every rule-floated window (the `Super+N`
    /// note, the launcher) for an instant and resized every tiled neighbour twice. See
    /// [`Self::map_toplevel_on_initial_commit`].
    unmapped_toplevels: HashMap<ObjectId, ToplevelSurface>,
    /// Maps X11 window IDs to tracked `XWayland` windows (normal + override-redirect menus).
    pub(crate) x11_windows: HashMap<u32, TrackedX11Window>,
    /// Tracks active `wlr-layer-shell` surfaces for verification and exclusive-zone calculation.
    layer_surfaces: Vec<LayerSurface>,
    /// A layer surface that did not close when it had to, and so lost its claim on the
    /// keyboard; see [`chat_panel`].
    overdue_layer: Option<ObjectId>,
    /// The `on_demand` layer surface the user gave the keyboard to; see [`layer_shell`].
    on_demand_layer: Option<WlSurface>,
    /// The last chat panel that was focused for appearing.
    seen_chat_panel: Option<ObjectId>,
    /// Tracks `xdg_popup` trees (menus, dropdowns, tooltips) and their positions.
    popups: PopupManager,
    /// Active `ext-session-lock-v1` lock surfaces while the session is locked.
    lock_surfaces: Vec<LockSurface>,
    /// Whether an `ext-session-lock-v1` lock is currently active (fail-closed until unlock).
    session_locked: bool,
    /// The lock we confirmed with `locked`; only it may end the session lock.
    confirmed_lock: Option<ConfirmedSessionLock>,
    /// Whether at least one lock surface has committed a frame during the active lock.
    lock_surface_committed: bool,
    /// Tracks `ext-idle-notify-v1` subscriptions and inactivity auto-lock state (`Send`-safe).
    idle_tracker: IdleTracker,
    /// `zwp_idle_inhibit_manager_v1` global (kept alive for clients).
    _idle_inhibit_state: smithay::wayland::idle_inhibit::IdleInhibitManagerState,
    /// Surfaces with a live `zwp_idle_inhibitor_v1` (one entry per inhibitor; see the
    /// `idle_inhibit` submodule).
    idle_inhibitors: Vec<WlSurface>,
    /// Manual stay-awake level and its logind sleep blocker ([`crate::stay_awake`]).
    stay_awake: crate::stay_awake::StayAwake,
    /// Automatic idle-lock requests so far ([`Self::idle_lock_requests`]).
    idle_lock_requests: u64,
    /// Most recently committed `wl_shm` pixel snapshots keyed by unique surface [`ObjectId`].
    shm_buffers: HashMap<ObjectId, CapturedShmBuffer>,
    /// Monotonic counter stamped onto newly captured `wl_shm` buffers for GPU texture caching.
    next_shm_revision: u64,
    /// Most recently committed GPU `dmabuf` buffers keyed by unique surface [`ObjectId`].
    dmabuf_buffers: HashMap<ObjectId, CommittedDmabuf>,
    /// Superseded `dmabuf` `WlBuffer`s released right after the next GLES frame finishes.
    retired_dmabuf_buffers: Vec<WlBuffer>,
    /// Reload-restored client PIDs mapped to their saved tiling slot, tags, and focus flag.
    pending_restores: HashMap<i32, PendingRestore>,
    /// Reload-restored GUI apps matched by `app_id` (handles apps like Firefox/Brave that fork
    /// through wrapper scripts and connect under a child PID).
    pending_app_restores: Vec<PendingAppRestore>,
    /// Windows of applications the AI started; they never take the keyboard from the user.
    ai_windows: ai_windows::AiWindows,
    /// Screen-capture sessions, frames and the published window list.
    capture: capture_protocol::CaptureProtocolState,
    /// Layout transactions: tiled geometry changes reach the screen together (see
    /// [`crate::transaction`] and the `layout_txn` submodule).
    layout_txn: LayoutTransactions<layout_txn::ClosingSnapshot>,
    /// What each surface of a transaction member showed when the transaction started; drawn
    /// instead of its live buffer until the transaction commits.
    saved_buffers: HashMap<ObjectId, layout_txn::SavedBuffer>,
}

impl HeadlessWaylandState {
    fn new(
        dh: &DisplayHandle,
        config: TrellisConfig,
        phys_width: u32,
        phys_height: u32,
        output_scale: u32,
    ) -> Result<Self, HeadlessError> {
        let scale = output_scale.clamp(1, 4);
        let logical_width = (phys_width / scale).max(1);
        let logical_height = (phys_height / scale).max(1);

        let core = new_headless_core(config, logical_width, logical_height)?;

        let compositor_state = CompositorState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, vec![]);
        let dmabuf_state = DmabufState::new();
        let viewporter_state = ViewporterState::new::<Self>(dh);
        let data_device_state = DataDeviceState::new::<Self>(dh);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        let repeat_delay = i32::from(core.config().input.repeat_delay_ms);
        let repeat_rate = i32::from(core.config().input.repeat_rate);
        let keyboard = seat
            .add_keyboard(XkbConfig::default(), repeat_delay, repeat_rate)
            .map_err(|err| HeadlessError::WaylandInit(format!("add_keyboard failed: {err}")))?;
        let pointer = seat.add_pointer();
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(dh, |_client| true);
        let xwayland_shell_state = XWaylandShellState::new::<Self>(dh);
        let _idle_notifier_global = dh.create_global::<Self, ExtIdleNotifierV1, _>(2, ());
        let idle_inhibit_state =
            smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Self>(dh);
        let capture = capture_protocol::CaptureProtocolState::new(dh);

        let output = create_headless_output(dh, phys_width, phys_height, scale);

        Ok(Self {
            core,
            display_handle: dh.clone(),
            compositor_state,
            shm_state,
            dmabuf_state,
            dmabuf_global: None,
            _viewporter_state: viewporter_state,
            data_device_state,
            seat_state,
            seat,
            keyboard,
            pointer,
            _output_manager_state: output_manager_state,
            xdg_shell_state,
            _xdg_decoration_state: xdg_decoration_state,
            layer_shell_state,
            session_lock_state,
            xwayland_shell_state,
            xwm: None,
            x11_display: None,
            pending_x11_selection_sends: Vec::new(),
            output,
            output_size: (logical_width, logical_height),
            output_scale: scale,
            pointer_pos: (
                f64::from(logical_width) * 0.5,
                f64::from(logical_height) * 0.5,
            ),
            next_serial: 1,
            start_time: Instant::now(),
            surface_dirty: true,
            redraw_hints: RedrawHints::default(),
            placeholder_ids: Vec::new(),
            toplevels: HashMap::new(),
            unmapped_toplevels: HashMap::new(),
            x11_windows: HashMap::new(),
            layer_surfaces: Vec::new(),
            overdue_layer: None,
            on_demand_layer: None,
            seen_chat_panel: None,
            popups: PopupManager::default(),
            lock_surfaces: Vec::new(),
            session_locked: false,
            confirmed_lock: None,
            lock_surface_committed: false,
            idle_tracker: IdleTracker::new(),
            _idle_inhibit_state: idle_inhibit_state,
            idle_inhibitors: Vec::new(),
            stay_awake: crate::stay_awake::StayAwake::default(),
            idle_lock_requests: 0,
            shm_buffers: HashMap::new(),
            next_shm_revision: 0,
            dmabuf_buffers: HashMap::new(),
            retired_dmabuf_buffers: Vec::new(),
            pending_restores: HashMap::new(),
            pending_app_restores: Vec::new(),
            ai_windows: ai_windows::AiWindows::default(),
            capture,
            layout_txn: LayoutTransactions::new(),
            saved_buffers: HashMap::new(),
        })
    }

    fn alloc_serial(&mut self) -> Serial {
        let s = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1);
        Serial::from(s)
    }

    fn elapsed_ms(&self) -> u32 {
        u32::try_from(self.start_time.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    /// Seeds starter welcome placeholder windows that are automatically unmapped the moment
    /// the first real Wayland client (`foot`, etc.) maps a toplevel window.
    pub fn seed_starter_placeholders(&mut self, specs: Vec<NewWindowSpec>) {
        for spec in specs {
            let id = self.core.map_window(spec);
            self.placeholder_ids.push(id);
        }
        self.surface_dirty = true;
    }

    pub(crate) fn clear_placeholders_if_present(&mut self) {
        if self.placeholder_ids.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.placeholder_ids);
        for id in ids {
            self.core.unmap_window(id);
        }
    }

    /// Returns and clears whether a cheap redraw is needed (GPU buffer commit or cursor
    /// motion) that does not require rebuilding the CPU base frame.
    pub const fn take_light_redraw(&mut self) -> bool {
        let needed = self.redraw_hints.gpu || self.redraw_hints.cursor;
        self.redraw_hints = RedrawHints {
            gpu: false,
            cursor: false,
        };
        needed
    }

    /// Returns `true` if a client committed a new surface buffer or mapped/unmapped a window
    /// since the last check, resetting the flag to `false`.
    pub const fn take_surface_dirty(&mut self) -> bool {
        let was = self.surface_dirty;
        self.surface_dirty = false;
        was
    }

    /// Returns the current logical pointer position `(x, y)`.
    #[must_use]
    pub const fn pointer_position(&self) -> (f64, f64) {
        self.pointer_pos
    }

    /// Completes a pending `unlock_and_destroy` **only** if it came from the confirmed locker:
    /// its lock object must now be destroyed while its client is still connected. A refused
    /// locker's unlock leaves the confirmed object alive; a crashed locker has no live client.
    /// Either way the session stays locked (fail closed).
    pub(crate) fn resolve_pending_unlock(&mut self) {
        let Some(confirmed) = self.confirmed_lock.as_mut() else {
            return;
        };
        if !std::mem::take(&mut confirmed.unlock_requested) || !self.session_locked {
            return;
        }
        let owner_object_gone = !confirmed.object.is_alive();
        let owner_client_connected = confirmed.client.as_ref().is_some_and(|id| {
            self.display_handle
                .backend_handle()
                .get_client_data(id.clone())
                .is_ok()
        });
        if !(owner_object_gone && owner_client_connected) {
            warn!(
                "ignoring ext-session-lock-v1 unlock that did not come from the session's locker"
            );
            return;
        }
        self.session_locked = false;
        self.confirmed_lock = None;
        self.lock_surface_committed = false;
        for ls in std::mem::take(&mut self.lock_surfaces) {
            self.purge_surface_tree_buffers(ls.wl_surface());
        }
        // Clears only the ScreenLock trigger; any independent UserHotkey blackout & clipboard
        // mask remain strictly preserved inside PrivacyGate.
        let _ = self.core.privacy_gate_mut().set_screen_locked(false);
        // Re-arm inactivity tracking on unlock (e.g., after fingerprint unlock with no keyboard events).
        self.idle_tracker.last_input_activity = Instant::now();
        self.idle_tracker.lock_triggered = false;
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.surface_dirty = true;
        info!("ext-session-lock-v1 unlocked");
    }

    /// `true` while the confirmed `ext_session_lock_v1` object (and its client) is still alive.
    fn active_session_lock_is_live(&self) -> bool {
        self.confirmed_lock.as_ref().is_some_and(|confirmed| {
            confirmed.object.is_alive()
                && self
                    .display_handle
                    .get_client(confirmed.object.id())
                    .is_ok()
        })
    }

    /// Synchronizes `wl_keyboard`, `X11Wm` activation, and `wl_data_device` (clipboard) focus
    /// with [`CompositorCore`]'s currently focused window.
    pub fn sync_keyboard_focus(&mut self) {
        let focused_surface = if self.session_locked {
            self.lock_surfaces.last().map(|ls| ls.wl_surface().clone())
        } else {
            let focused_id = self.core.export_wm_state().focused_window_id;
            for x11 in self.x11_windows.values() {
                if !x11.override_redirect && x11.window_id.is_some() {
                    let active = x11.window_id == focused_id;
                    let _ = x11.surface.set_activated(active);
                }
            }
            // A mapped `exclusive` top/overlay layer surface (the `Super+R` menu) holds the
            // keyboard over any window, and so does an `on_demand` one the user chose (the chat
            // panel); see `layer_shell`.
            let layer = self.keyboard_layer();
            layer.or_else(|| {
                focused_id.and_then(|wid| {
                    self.toplevels
                        .values()
                        .find(|t| t.window_id == wid)
                        .map(|t| t.surface.wl_surface().clone())
                        .or_else(|| {
                            self.x11_windows
                                .values()
                                .find(|x| x.window_id == Some(wid))
                                .and_then(|x| x.surface.wl_surface())
                        })
                })
            })
        };
        let focused_client = focused_surface
            .as_ref()
            .and_then(|surf| self.display_handle.get_client(surf.id()).ok());
        set_data_device_focus(&self.display_handle, &self.seat, focused_client);

        let serial = self.alloc_serial();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, focused_surface, serial);
    }

    /// Applies a validated hot-reloaded [`TrellisConfig`] live, updating tiling, theme,
    /// focus-follows-mouse, and keyboard repeat settings without closing open windows.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Proto`] if compiling updated window rules fails.
    pub fn apply_config(&mut self, config: TrellisConfig) -> Result<(), HeadlessError> {
        let repeat_rate = i32::from(config.input.repeat_rate);
        let repeat_delay = i32::from(config.input.repeat_delay_ms);
        self.core.apply_config(config)?;
        self.keyboard.change_repeat_info(repeat_rate, repeat_delay);
        self.idle_tracker.lock_triggered = false;
        self.idle_tracker.last_input_activity = Instant::now();
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
        Ok(())
    }

    /// Queues a superseded GPU buffer for release after the next presented frame. If frames
    /// stop being presented (e.g. switched to another VT), the oldest are released early so
    /// the queue stays bounded.
    fn retire_dmabuf(&mut self, buffer: WlBuffer) {
        const MAX_RETIRED: usize = 64;
        self.retired_dmabuf_buffers.push(buffer);
        if self.retired_dmabuf_buffers.len() > MAX_RETIRED {
            let excess = self.retired_dmabuf_buffers.len() - MAX_RETIRED;
            for old in self.retired_dmabuf_buffers.drain(..excess) {
                if old.is_alive() {
                    old.release();
                }
            }
        }
    }

    /// Sends a release for every key the seat still considers pressed.
    ///
    /// Used when input stops reaching us mid-chord (VT switch / session pause): otherwise the
    /// focused client keeps seeing e.g. Ctrl+Alt held after switching back.
    pub fn release_all_pressed_keys(&mut self) {
        let pressed: Vec<u32> = self
            .keyboard
            .pressed_keys()
            .iter()
            .map(|k| k.raw())
            .collect();
        for code in pressed {
            self.forward_key_event(code, KeyState::Released);
        }
    }

    /// How long since the last user input.
    #[must_use]
    pub fn input_idle_for(&self) -> Duration {
        self.idle_tracker.last_input_activity.elapsed()
    }

    /// How long automatic idle actions (idle lock, idle screen-off) have been waiting: zero
    /// while idle is inhibited (an app's inhibitor or manual stay-awake), otherwise the time
    /// since the later of the last input and the end of the last inhibition.
    #[must_use]
    pub fn automatic_idle_for(&self) -> Duration {
        if self.idle_tracker.inhibited {
            return Duration::ZERO;
        }
        self.idle_tracker
            .last_input_activity
            .max(self.idle_tracker.inhibit_ended)
            .elapsed()
    }

    /// The idle time [`crate::screen_power::ScreenPowerPolicy`] should judge: plain input
    /// idle on the lock screen (stay-awake never keeps the lock screen lit), otherwise
    /// [`Self::automatic_idle_for`].
    #[must_use]
    pub fn idle_for_screen_power(&self) -> Duration {
        if self.session_locked {
            self.input_idle_for()
        } else {
            self.automatic_idle_for()
        }
    }

    /// Whether an `ext-session-lock-v1` lock is active.
    #[must_use]
    pub const fn session_locked(&self) -> bool {
        self.session_locked
    }

    /// Records fresh user input activity, waking any idled `ext_idle_notification_v1` timers.
    pub fn notify_input_activity(&mut self) {
        let now = Instant::now();
        self.idle_tracker.last_input_activity = now;
        self.idle_tracker.lock_triggered = false;
        self.idle_tracker
            .notifications
            .retain(|entry| entry.resource.is_alive());
        for entry in &mut self.idle_tracker.notifications {
            entry.since = now;
            if entry.is_idle {
                entry.resource.resumed();
                entry.is_idle = false;
            }
        }
    }

    /// Updates idle inhibition state (respecting `ignore_inhibit` input-only notifications).
    pub fn set_idle_inhibited(&mut self, inhibited: bool) {
        if self.idle_tracker.inhibited == inhibited {
            return;
        }
        self.idle_tracker.inhibited = inhibited;
        let now = Instant::now();
        self.idle_tracker
            .notifications
            .retain(|entry| entry.resource.is_alive());
        for entry in &mut self.idle_tracker.notifications {
            if entry.ignore_inhibit {
                continue;
            }
            if inhibited {
                if entry.is_idle {
                    entry.resource.resumed();
                    entry.is_idle = false;
                }
            } else {
                entry.since = now;
            }
        }
        if !inhibited {
            // The idle-lock countdown restarts now, like wlroots re-arming its timers.
            self.idle_tracker.inhibit_ended = now;
        }
    }

    /// Evaluates idle timers and returns `true` when automatic idle screen locking should trigger.
    pub fn tick_idle_notifications(&mut self) -> bool {
        self.idle_tracker
            .notifications
            .retain(|entry| entry.resource.is_alive());
        let inhibited = self.idle_tracker.inhibited;
        for entry in &mut self.idle_tracker.notifications {
            if !entry.is_idle
                && (!inhibited || entry.ignore_inhibit)
                && entry.since.elapsed() >= entry.timeout
            {
                entry.resource.idled();
                entry.is_idle = true;
            }
        }

        let idle_secs = self.core.config().privacy.idle_lock_timeout_secs;
        if idle_secs > 0
            && !self.session_locked
            && !self.idle_tracker.inhibited
            && !self.idle_tracker.lock_triggered
            && self.automatic_idle_for() >= Duration::from_secs(idle_secs)
        {
            self.idle_tracker.lock_triggered = true;
            self.idle_lock_requests = self.idle_lock_requests.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Forwards a physical/nested XKB keycode (`evdev + 8`) to the currently focused Wayland
    /// client via `wl_keyboard`.
    pub fn forward_key_event(&mut self, xkb_keycode: u32, state: KeyState) {
        self.notify_input_activity();
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let keyboard = self.keyboard.clone();
        let _ = keyboard.input(self, xkb_keycode.into(), state, serial, time, |_, _, _| {
            FilterResult::<()>::Forward
        });
    }

    /// Applies relative pointer motion `(dx, dy)` (e.g., from `libinput` on `--drm`) and
    /// forwards `wl_pointer::motion` to the surface under the cursor.
    pub fn handle_pointer_delta(&mut self, dx: f64, dy: f64) {
        if dx.abs() <= f64::EPSILON && dy.abs() <= f64::EPSILON {
            return;
        }
        let next_x = self.pointer_pos.0 + dx;
        let next_y = self.pointer_pos.1 + dy;
        self.handle_pointer_absolute(next_x, next_y);
    }

    /// Moves the pointer to absolute output coordinates `(x, y)` (clamped to output bounds)
    /// and forwards `wl_pointer::motion` to the surface under the cursor.
    pub fn handle_pointer_absolute(&mut self, x: f64, y: f64) {
        self.notify_input_activity();
        let max_x = f64::from(self.output_size.0.saturating_sub(1));
        let max_y = f64::from(self.output_size.1.saturating_sub(1));
        let cx = if x.is_finite() {
            x.clamp(0.0, max_x)
        } else {
            self.pointer_pos.0
        };
        let cy = if y.is_finite() {
            y.clamp(0.0, max_y)
        } else {
            self.pointer_pos.1
        };
        self.pointer_pos = (cx, cy);
        // The cursor is a GPU sprite on live backends: moving it needs no CPU base rebuild.
        self.redraw_hints.cursor = true;

        // Sloppy focus-follows-mouse: entering another window immediately focuses it while
        // drifting into gaps or the top status bar preserves the last focused window.
        if self.core.config().input.focus_follows_mouse
            && !self.session_locked
            && let Some(win_id) = self.window_id_under_pointer()
            && self.core.export_wm_state().focused_window_id != Some(win_id)
        {
            self.core.focus_window(Some(win_id));
            self.sync_keyboard_focus();
            self.push_all_toplevel_configures();
            // Focus borders live in the base frame.
            self.surface_dirty = true;
        }

        let focus = self
            .surface_under_pointer()
            .map(|(_, surf, origin)| (surf, origin));
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: Point::from((cx, cy)),
                serial,
                time,
            },
        );
        pointer.frame(self);
    }
    /// Wayland toplevels paired with their core summary in stacking order (bottom to top, the
    /// core's window order). Painting walks this forwards and hit-testing backwards, so what is
    /// drawn on top is also what receives the pointer.
    fn toplevels_in_stack_order<'a>(
        &'a self,
        wm: &'a WmState,
    ) -> Vec<(&'a TrackedToplevel, &'a trellis_proto::WindowSummary)> {
        wm.windows
            .iter()
            .filter_map(|summary| {
                self.toplevels
                    .values()
                    .find(|t| t.window_id == summary.id)
                    .map(|t| (t, summary))
            })
            .collect()
    }

    /// Open `xdg_popup` surfaces of windows visible on the active tags, bottom-to-top, with
    /// the logical position of each popup's *surface* origin.
    ///
    /// Same placement rule as Smithay's desktop renderer: window position + popup offset
    /// (relative to the parent's window geometry) - the popup's own geometry origin.
    fn visible_popups(&self) -> Vec<(WlSurface, Point<i32, Logical>)> {
        if self.session_locked || self.toplevels.is_empty() {
            return Vec::new();
        }
        let wm = self.core.export_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let mut out = Vec::new();
        for want_floating in [false, true] {
            for summary in &wm.windows {
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let Some(tracked) = self.toplevels.values().find(|t| t.window_id == summary.id)
                else {
                    continue;
                };
                let win_loc = Point::<i32, Logical>::from((summary.geometry.x, summary.geometry.y));
                for (popup, offset) in
                    PopupManager::popups_for_surface(tracked.surface.wl_surface())
                {
                    if !self.popup_is_mapped(popup.wl_surface()) {
                        continue;
                    }
                    let origin = win_loc + offset - popup.geometry().loc;
                    out.push((popup.wl_surface().clone(), origin));
                }
            }
        }
        out
    }

    /// A popup is shown only once it is really mapped: a commit has applied an acknowledged
    /// configure (so its position is final) and its root surface has a buffer. Clients such as
    /// Firefox commit content to a *subsurface* before acknowledging the popup's configure;
    /// drawing then would flash the menu at the parent window's top-left corner.
    fn popup_is_mapped(&self, surface: &WlSurface) -> bool {
        let positioned = with_states(surface, |states| {
            states
                .data_map
                .get::<XdgPopupSurfaceData>()
                .and_then(|data| data.lock().ok().map(|attrs| attrs.current_serial.is_some()))
                .unwrap_or(false)
        });
        let id = surface.id();
        positioned && (self.shm_buffers.contains_key(&id) || self.dmabuf_buffers.contains_key(&id))
    }

    /// Topmost popup under the pointer (by its window geometry) and its surface origin.
    fn popup_under_pointer(&self) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (px, py) = self.pointer_pos;
        self.visible_popups()
            .into_iter()
            .rev()
            .find_map(|(surface, origin)| {
                let popup = self.popups.find_popup(&surface)?;
                let geo = popup.geometry();
                let x0 = f64::from(origin.x.saturating_add(geo.loc.x));
                let y0 = f64::from(origin.y.saturating_add(geo.loc.y));
                let inside = px >= x0
                    && py >= y0
                    && px < x0 + f64::from(geo.size.w.max(0))
                    && py < y0 + f64::from(geo.size.h.max(0));
                inside.then(|| {
                    (
                        surface,
                        Point::from((f64::from(origin.x), f64::from(origin.y))),
                    )
                })
            })
    }

    /// Sends `popup_done` to every open popup (e.g. on a click outside all menus).
    fn dismiss_all_popups(&mut self) {
        let mut any = false;
        for tracked in self.toplevels.values() {
            let root = tracked.surface.wl_surface();
            let popups: Vec<PopupKind> = PopupManager::popups_for_surface(root)
                .map(|(p, _)| p)
                .collect();
            for popup in popups {
                let _ = PopupManager::dismiss_popup(root, &popup);
                any = true;
            }
        }
        if any {
            self.surface_dirty = true;
        }
    }

    /// Every surface (popups and their subsurfaces) of all visible popups, bottom-to-top,
    /// with logical locations, for the renderers.
    fn popup_surface_tree_locs(&self) -> Vec<(WlSurface, Point<i32, Logical>)> {
        let mut out = Vec::new();
        for (root, origin) in self.visible_popups() {
            with_surface_tree_upward(
                &root,
                origin,
                |_surf, states, parent_loc| {
                    TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
                },
                |surf, states, parent_loc| {
                    out.push((surf.clone(), *parent_loc + subsurface_loc(states)));
                },
                |_surf, _states, _loc| true,
            );
        }
        out
    }

    /// Full-output physical clip rectangle (popups may extend outside their parent window).
    fn output_clip_physical(&self) -> Rectangle<i32, Physical> {
        let scale = self.output_scale.max(1);
        Rectangle::new(
            Point::from((0, 0)),
            Size::from((
                i32::try_from(self.output_size.0.saturating_mul(scale)).unwrap_or(i32::MAX),
                i32::try_from(self.output_size.1.saturating_mul(scale)).unwrap_or(i32::MAX),
            )),
        )
    }

    /// Refreshes `wl_pointer` enter/leave focus at the current pointer position without
    /// moving the cursor (ensures newly mapped windows receive clicks immediately).
    pub fn sync_pointer_focus(&mut self) {
        let (cx, cy) = self.pointer_pos;
        let focus = self
            .surface_under_pointer()
            .map(|(_, surf, origin)| (surf, origin));
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let pointer = self.pointer.clone();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: Point::from((cx, cy)),
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    /// Handles a mouse button press/release (switching status-bar workspace tags or focusing
    /// the clicked window on press) and forwards `wl_pointer::button` to the Wayland surface
    /// under the cursor.
    pub fn handle_pointer_button(&mut self, button_code: u32, state: ButtonState) {
        self.notify_input_activity();
        if state == ButtonState::Pressed && self.popup_under_pointer().is_none() {
            // A press outside every open menu closes them (xdg_popup.popup_done).
            self.dismiss_all_popups();
        }
        if state == ButtonState::Pressed && !self.session_locked {
            let bar_cfg = &self.core.config().bar;
            if bar_cfg.enabled
                && bar_cfg.has_module(trellis_proto::config::BarModule::Tags)
                && let Some(tag) = hit_test_bar_tag(
                    self.pointer_pos.0,
                    self.pointer_pos.1,
                    bar_cfg.edge,
                    u32::from(bar_cfg.height_px),
                    self.output_size.1,
                )
                && let Some(mask) = TagMask::from_tag(tag)
            {
                self.core.view_tags(mask);
                self.release_on_demand_layer();
                self.sync_keyboard_focus();
                self.sync_pointer_focus();
                self.push_all_toplevel_configures();
                self.surface_dirty = true;
                return;
            }

            match self.surface_under_pointer() {
                Some((Some(win_id), ..)) => {
                    let released = self.release_on_demand_layer();
                    if released || self.core.export_wm_state().focused_window_id != Some(win_id) {
                        self.core.focus_window(Some(win_id));
                        self.sync_keyboard_focus();
                        self.push_all_toplevel_configures();
                        self.surface_dirty = true;
                    }
                }
                Some((None, surface, _)) => self.focus_on_demand_layer(&surface),
                None => {}
            }
        }

        self.sync_pointer_focus();
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let pointer = self.pointer.clone();
        pointer.button(
            self,
            &ButtonEvent {
                serial,
                time,
                button: button_code,
                state,
            },
        );
        pointer.frame(self);
    }

    /// Finds any visible window (real Wayland client OR starter placeholder) at `pointer_pos`.
    fn window_id_under_pointer(&self) -> Option<u64> {
        // Same hit test that delivers pointer events, so the window that gets focus on click
        // is always the one receiving the click. Popups/menus and override-redirect windows
        // report `None`, so clicking a menu never focuses a window underneath.
        self.surface_under_pointer().and_then(|(id, _, _)| id)
    }

    /// Forwards a pointer scroll/axis event to the Wayland surface under the cursor.
    pub fn handle_pointer_axis(&mut self, horiz: f64, vert: f64, source: AxisSource) {
        self.notify_input_activity();
        let time = self.elapsed_ms();
        let mut frame = AxisFrame::new(time).source(source);
        if horiz.abs() > f64::EPSILON {
            frame = frame.value(Axis::Horizontal, horiz);
        }
        if vert.abs() > f64::EPSILON {
            frame = frame.value(Axis::Vertical, vert);
        }
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    fn surface_under_pointer(&self) -> Option<(Option<u64>, WlSurface, Point<f64, Logical>)> {
        if self.session_locked {
            return self
                .lock_surfaces
                .last()
                .map(|ls| (None, ls.wl_surface().clone(), Point::from((0.0, 0.0))));
        }

        let (px, py) = self.pointer_pos;
        if let Some((popup, origin)) = self.popup_under_pointer() {
            return Some((None, popup, origin));
        }
        let wm = self.core.export_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);

        // 1. Unmanaged X11 override-redirect popups/menus (e.g., VLC dropdown menus) sit topmost.
        for x11 in self.x11_windows.values() {
            if !x11.override_redirect || !x11.surface.is_mapped() {
                continue;
            }
            let Some(wl) = x11.surface.wl_surface() else {
                continue;
            };
            let geo = x11.surface.geometry();
            let x0 = f64::from(geo.loc.x);
            let y0 = f64::from(geo.loc.y);
            let x1 = x0 + f64::from(geo.size.w.max(0));
            let y1 = y0 + f64::from(geo.size.h.max(0));
            if px >= x0 && px < x1 && py >= y0 && py < y1 {
                return Some((None, wl, Point::from((x0, y0))));
            }
        }

        // 2a. Other `top`/`overlay` layer surfaces (the `Super+R` menu) sit above everything.
        if let Some((surface, origin)) = self.free_layer_under_pointer(px, py) {
            return Some((None, surface, origin));
        }

        // 2b. Top/bottom `wlr-layer-shell` status bar (`trellis-shell --layer-shell`) so
        // clickable & scrollable right-side widgets (Audio, Power, Tools) receive `wl_pointer`.
        if let Some(ls) = self.trellis_bar_layer() {
            let bar_cfg = &self.core.config().bar;
            if bar_cfg.enabled {
                let bar_h = f64::from(u32::from(bar_cfg.height_px));
                let out_w = f64::from(self.output_size.0);
                let out_h = f64::from(self.output_size.1);
                let bar_y = match bar_cfg.edge {
                    BarEdge::Top => 0.0,
                    BarEdge::Bottom => (out_h - bar_h).max(0.0),
                };
                if px >= 0.0 && px < out_w && py >= bar_y && py < bar_y + bar_h {
                    return Some((None, ls.wl_surface().clone(), Point::from((0.0, bar_y))));
                }
            }
        }

        // 3. Managed Wayland and XWayland windows (floating above tiled).
        for want_floating in [true, false] {
            for (tracked, summary) in self.toplevels_in_stack_order(&wm).into_iter().rev() {
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let x0 = f64::from(summary.geometry.x);
                let y0 = f64::from(summary.geometry.y);
                let x1 = x0 + f64::from(summary.geometry.width);
                let y1 = y0 + f64::from(summary.geometry.height);
                if px >= x0 && px < x1 && py >= y0 && py < y1 {
                    let geo_off = xdg_geometry_offset(&tracked.surface);
                    return Some((
                        Some(tracked.window_id),
                        tracked.surface.wl_surface().clone(),
                        Point::from((x0 - f64::from(geo_off.x), y0 - f64::from(geo_off.y))),
                    ));
                }
            }
            for x11 in self.x11_windows.values() {
                let Some(win_id) = x11.window_id else {
                    continue;
                };
                let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) else {
                    continue;
                };
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let Some(wl) = x11.surface.wl_surface() else {
                    continue;
                };
                let x0 = f64::from(summary.geometry.x);
                let y0 = f64::from(summary.geometry.y);
                let x1 = x0 + f64::from(summary.geometry.width);
                let y1 = y0 + f64::from(summary.geometry.height);
                if px >= x0 && px < x1 && py >= y0 && py < y1 {
                    return Some((Some(win_id), wl, Point::from((x0, y0))));
                }
            }
        }
        None
    }

    /// Fires pending `wl_surface::frame` callbacks across all mapped surface trees (including
    /// child subsurfaces) and releases any superseded GPU `dmabuf` buffers after presentation.
    pub fn send_frame_callbacks(&mut self) {
        let time_ms = self.elapsed_ms();
        for tracked in self.toplevels.values() {
            fire_surface_tree_frame_callbacks(tracked.surface.wl_surface(), time_ms);
        }
        for x11 in self.x11_windows.values() {
            if let Some(wl) = x11.surface.wl_surface() {
                fire_surface_tree_frame_callbacks(&wl, time_ms);
            }
        }
        for ls in &self.layer_surfaces {
            fire_surface_tree_frame_callbacks(ls.wl_surface(), time_ms);
        }
        for (popup, _) in self.visible_popups() {
            fire_surface_tree_frame_callbacks(&popup, time_ms);
        }
        for lock in &self.lock_surfaces {
            fire_surface_tree_frame_callbacks(lock.wl_surface(), time_ms);
        }
        for buf in self.retired_dmabuf_buffers.drain(..) {
            buf.release();
        }
    }

    /// Pushes every tiled/floating window's authoritative [`Rect`] from [`CompositorCore`]
    /// back to its Wayland `xdg_toplevel` or `XWayland` `X11Surface`.
    ///
    /// A Wayland toplevel gets a `configure` only if its size or states (activated, tiled
    /// edges) differ from what it was last sent, or if it has not had its first configure yet.
    ///
    /// Every call also reports the layout to the layout transaction (see
    /// [`crate::transaction`]): resized tiled windows keep being drawn at their previous
    /// geometry until they answer these configures or the transaction times out.
    pub(crate) fn push_all_toplevel_configures(&mut self) {
        let wm = self.core.export_wm_state();
        let mut waits: HashMap<u64, ReadyWhen> = HashMap::new();
        for tracked in self.toplevels.values() {
            if let Some(summary) = wm.windows.iter().find(|w| w.id == tracked.window_id) {
                let w = i32::try_from(summary.geometry.width).unwrap_or(0);
                let h = i32::try_from(summary.geometry.height).unwrap_or(0);
                let is_focused = wm.focused_window_id == Some(tracked.window_id);
                let is_tiled = !summary.floating;
                tracked.surface.with_pending_state(|state| {
                    state.size = Some(Size::from((w, h)));
                    if is_focused {
                        state.states.set(xdg_toplevel::State::Activated);
                    } else {
                        state.states.unset(xdg_toplevel::State::Activated);
                    }
                    for edge in [
                        xdg_toplevel::State::TiledLeft,
                        xdg_toplevel::State::TiledRight,
                        xdg_toplevel::State::TiledTop,
                        xdg_toplevel::State::TiledBottom,
                    ] {
                        if is_tiled {
                            state.states.set(edge);
                        } else {
                            state.states.unset(edge);
                        }
                    }
                });
                // Only windows whose size or states actually changed hear about it: an
                // unconditional configure to every window on every focus change made each
                // client re-commit (and some redraw) once per window per focus change.
                let serial = if tracked.surface.is_initial_configure_sent() {
                    tracked.surface.send_pending_configure()
                } else {
                    Some(tracked.surface.send_configure())
                };
                if let Some(serial) = serial {
                    waits.insert(tracked.window_id, ReadyWhen::AckedSerial(u32::from(serial)));
                }
            }
        }
        for x11 in self.x11_windows.values() {
            let Some(win_id) = x11.window_id else {
                continue;
            };
            if let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) {
                let rect = Rectangle::new(
                    Point::from((summary.geometry.x, summary.geometry.y)),
                    Size::from((
                        i32::try_from(summary.geometry.width).unwrap_or(1).max(1),
                        i32::try_from(summary.geometry.height).unwrap_or(1).max(1),
                    )),
                );
                let is_focused = wm.focused_window_id == Some(win_id);
                // X11 has no configure serials: a window that grows is ready once it commits a
                // buffer of its new size. One that only shrinks need not redraw (X11 gets no
                // `Expose` for a shrink) and its old buffer, clipped, already fills the smaller
                // tile, so nothing waits for it. `Xwayland` may also have committed the right
                // buffer before the window mapped.
                let target = (
                    summary.geometry.width.max(1),
                    summary.geometry.height.max(1),
                );
                let grows = self
                    .layout_txn
                    .shown_tiled_rect(win_id)
                    .is_none_or(|shown| {
                        summary.geometry.width > shown.width
                            || summary.geometry.height > shown.height
                    });
                let has_target_buffer = x11
                    .surface
                    .wl_surface()
                    .and_then(|wl| self.committed_logical_size(&wl.id()))
                    == Some(target);
                if grows && !has_target_buffer {
                    waits.insert(
                        win_id,
                        ReadyWhen::BufferSize {
                            width: target.0,
                            height: target.1,
                        },
                    );
                }
                let _ = x11.surface.configure(rect);
                let _ = x11.surface.set_activated(is_focused);
                if is_focused && let Some(ref mut xwm) = self.xwm {
                    let _ = xwm.raise_window(&x11.surface);
                }
            }
        }
        self.record_layout(&waits);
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

    /// Returns the latest committed `wl_shm` pixel snapshot of the Trellis bar
    /// (`trellis-shell --layer-shell`, namespace `trellis-bar`), if it has committed a buffer.
    /// Other layer surfaces (launcher menus, notifications) are never returned.
    #[must_use]
    pub fn latest_layer_shm_buffer(&self) -> Option<&CapturedShmBuffer> {
        self.layer_surfaces
            .iter()
            .rev()
            .filter(|ls| layer_shell::is_trellis_bar(ls))
            .find_map(|ls| self.shm_buffers.get(&ls.wl_surface().id()))
    }

    /// Returns the current logical virtual output size `(width, height)`.
    #[must_use]
    pub const fn output_size(&self) -> (u32, u32) {
        self.output_size
    }

    /// Returns the active integer `HiDPI` output scale (`1`, `2`, `3`, or `4`).
    #[must_use]
    pub const fn output_scale(&self) -> u32 {
        self.output_scale
    }

    /// Resizes the logical virtual output geometry and pushes updated tiled configures to all clients.
    pub fn resize_output(&mut self, width: u32, height: u32) {
        let scale = self.output_scale.max(1);
        let _ = self.resize_output_scaled(
            width.saturating_mul(scale),
            height.saturating_mul(scale),
            scale,
        );
    }

    /// Updates the primary output's physical resolution and integer `HiDPI` scale live.
    ///
    /// Propagates updated `wl_output` mode/scale, `xdg_toplevel` tiling geometry,
    /// `wlr-layer-shell` bar width, and `ext-session-lock-v1` surface dimensions after a
    /// bare-metal DRM monitor hotplug. Returns `true` if logical size or scale changed.
    pub fn resize_output_scaled(
        &mut self,
        physical_width: u32,
        physical_height: u32,
        scale: u32,
    ) -> bool {
        if physical_width == 0 || physical_height == 0 {
            return false;
        }
        let scale = scale.clamp(1, 4);
        let logical_w = (physical_width / scale).max(1);
        let logical_h = (physical_height / scale).max(1);
        if self.output_size == (logical_w, logical_h) && self.output_scale == scale {
            return false;
        }
        self.output_size = (logical_w, logical_h);
        self.output_scale = scale;

        let mode_width = i32::try_from(physical_width).unwrap_or(1920).max(1);
        let mode_height = i32::try_from(physical_height).unwrap_or(1080).max(1);
        let scale_i32 = i32::try_from(scale).unwrap_or(1);
        self.output.change_current_state(
            Some(OutputMode {
                size: (mode_width, mode_height).into(),
                refresh: 60_000,
            }),
            None,
            Some(OutputScale::Integer(scale_i32)),
            None,
        );

        let max_x = f64::from(logical_w.saturating_sub(1));
        let max_y = f64::from(logical_h.saturating_sub(1));
        self.pointer_pos = (
            self.pointer_pos.0.clamp(0.0, max_x),
            self.pointer_pos.1.clamp(0.0, max_y),
        );

        self.core.connect_output(
            DEFAULT_HEADLESS_OUTPUT,
            Rect {
                x: 0,
                y: 0,
                width: logical_w,
                height: logical_h,
            },
        );
        self.recompute_layer_insets();

        let out_w_i32 = i32::try_from(logical_w).unwrap_or(1920);
        for ls in &self.layer_surfaces {
            if !layer_shell::is_trellis_bar(ls) {
                self.reconfigure_free_layer(ls);
                continue;
            }
            let requested_h = with_states(ls.wl_surface(), |states| {
                let mut guard = states.cached_state.get::<LayerSurfaceCachedState>();
                let h = guard.current().size.h;
                drop(guard);
                h
            });
            let bar_h = if requested_h > 0 { requested_h } else { 28 };
            let target_size = Size::from((out_w_i32, bar_h));
            let changed = ls.with_pending_state(|s| {
                let diff = s.size != Some(target_size);
                s.size = Some(target_size);
                diff
            });
            if changed {
                ls.send_configure();
            }
        }
        for lock in &self.lock_surfaces {
            lock.with_pending_state(|s| {
                s.size = Some(Size::from((logical_w, logical_h)));
            });
            lock.send_configure();
        }
        // Saved frames were sized for the old output; show the new layout at once.
        self.finish_layout_transaction();
        self.surface_dirty = true;
        true
    }

    fn border_colors(&self) -> (RgbaColor, RgbaColor, RgbaColor) {
        let theme = &self.core.config().theme;
        let focused =
            RgbaColor::parse_hex("border_focused", &theme.border_focused).unwrap_or(RgbaColor {
                r: 0x6b,
                g: 0xa3,
                b: 0x68,
                a: 255,
            });
        let unfocused = RgbaColor::parse_hex("border_unfocused", &theme.border_unfocused)
            .unwrap_or(RgbaColor {
                r: 0x35,
                g: 0x3d,
                b: 0x37,
                a: 255,
            });
        let urgent = RgbaColor::parse_hex("urgent", &theme.urgent).unwrap_or(RgbaColor {
            r: 0xd9,
            g: 0x77,
            b: 0x57,
            a: 255,
        });
        (focused, unfocused, urgent)
    }

    /// Returns `true` when at least one currently visible toplevel (or child subsurface) on
    /// the active tag holds a live GPU `dmabuf` buffer.
    #[must_use]
    pub fn has_active_dmabuf_surfaces(&self) -> bool {
        if !self.session_locked && self.transaction_holds_dmabuf() {
            return true;
        }
        if self.dmabuf_buffers.is_empty() {
            return false;
        }
        if !self.session_locked
            && self.popup_surface_tree_locs().iter().any(|(surf, _)| {
                self.dmabuf_buffers
                    .get(&surf.id())
                    .is_some_and(|b| b.buffer.is_alive())
            })
        {
            return true;
        }
        if self.session_locked {
            // While locked ONLY the lock client's surface may reach the screen.
            return self.lock_surfaces.iter().any(|ls| {
                self.dmabuf_buffers
                    .get(&ls.wl_surface().id())
                    .is_some_and(|b| b.buffer.is_alive())
            });
        }
        let wm = self.presented_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let has_live_dmabuf = |root: &WlSurface| -> bool {
            let mut found = false;
            with_surface_tree_upward(
                root,
                (),
                |_surf, _states, ()| TraversalAction::DoChildren(()),
                |surf, _states, ()| {
                    if let Some(buf) = self.dmabuf_buffers.get(&surf.id())
                        && buf.buffer.is_alive()
                    {
                        found = true;
                    }
                },
                |_surf, _states, ()| true,
            );
            found
        };
        for (tracked, summary) in self.toplevels_in_stack_order(&wm) {
            if (summary.tag_mask & active_tags) != 0
                && has_live_dmabuf(tracked.surface.wl_surface())
            {
                return true;
            }
        }
        for x11 in self.x11_windows.values() {
            let visible = if x11.override_redirect {
                x11.surface.is_mapped()
            } else {
                x11.window_id.is_some_and(|wid| {
                    wm.windows
                        .iter()
                        .any(|w| w.id == wid && (w.tag_mask & active_tags) != 0)
                })
            };
            if visible
                && let Some(wl) = x11.surface.wl_surface()
                && has_live_dmabuf(&wl)
            {
                return true;
            }
        }
        false
    }

    /// Returns `true` if `zwp_linux_dmabuf_v1` has been advertised on this Wayland display.
    #[must_use]
    pub const fn has_dmabuf_global(&self) -> bool {
        self.dmabuf_global.is_some()
    }

    /// Blits committed `wl_shm` buffers from mapped toplevels and `wlr-layer-shell` surfaces
    /// onto `fb` (expected at physical resolution `output_size * output_scale`), including the
    /// software pointer cursor.
    pub fn composite_shm_overlays(&self, fb: &mut crate::headless_render::Framebuffer) {
        self.composite_shm_internal(fb, true);
    }

    /// Blits committed `wl_shm` windows and borders onto `fb` WITHOUT the software cursor
    /// (used by multi-pass GLES compositing so the cursor renders above GPU `dmabuf` windows).
    pub fn composite_shm_windows_only(&self, fb: &mut crate::headless_render::Framebuffer) {
        self.composite_shm_internal(fb, false);
    }

    /// Blits the newest `wl_shm` lock surface (the only content allowed while locked).
    fn composite_lock_surface_shm(
        &self,
        fb: &mut crate::headless_render::Framebuffer,
        out_scale: u32,
    ) {
        if let Some(lock_buf) = self
            .lock_surfaces
            .iter()
            .rev()
            .find_map(|ls| self.shm_buffers.get(&ls.wl_surface().id()))
        {
            let blit_scale = (out_scale / lock_buf.buffer_scale.max(1)).max(1);
            fb.blit_rgba_scaled(
                0,
                0,
                lock_buf.width,
                lock_buf.height,
                &lock_buf.rgba,
                blit_scale,
            );
        }
    }

    fn composite_shm_internal(
        &self,
        fb: &mut crate::headless_render::Framebuffer,
        draw_cursor: bool,
    ) {
        let out_scale = self.output_scale.max(1);
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);

        if self.session_locked {
            self.composite_lock_surface_shm(fb, out_scale);
            return;
        }

        let wm = self.presented_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let border_px = u32::from(self.core.config().theme.border_px).saturating_mul(out_scale);
        let (focused_col, unfocused_col, urgent_col) = self.border_colors();
        self.blit_free_layers(fb, false);
        self.composite_ghosts_cpu(fb, active_tags, out_scale, (border_px, unfocused_col));

        for want_floating in [false, true] {
            for (tracked, summary) in self.toplevels_in_stack_order(&wm) {
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let win_x = summary.geometry.x;
                let win_y = summary.geometry.y;
                let geo_off = xdg_geometry_offset(&tracked.surface);
                let surf_origin = Point::<i32, Logical>::from((
                    win_x.saturating_sub(geo_off.x),
                    win_y.saturating_sub(geo_off.y),
                ));
                let win_clip = Rect {
                    x: win_x.saturating_mul(out_scale_i32),
                    y: win_y.saturating_mul(out_scale_i32),
                    width: summary.geometry.width.saturating_mul(out_scale),
                    height: summary.geometry.height.saturating_mul(out_scale),
                };
                let mut drew_any_shm = false;
                with_surface_tree_upward(
                    tracked.surface.wl_surface(),
                    surf_origin,
                    |_surf, states, parent_loc| {
                        TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
                    },
                    |surf, states, parent_loc| {
                        let loc = *parent_loc + subsurface_loc(states);
                        if let Some(buf) = self.shm_for(&surf.id()) {
                            let phys_x = loc.x.saturating_mul(out_scale_i32);
                            let phys_y = loc.y.saturating_mul(out_scale_i32);
                            let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
                            fb.blit_rgba_scaled_clipped(
                                phys_x, phys_y, buf.width, buf.height, &buf.rgba, blit_scale,
                                win_clip,
                            );
                            drew_any_shm = true;
                        }
                    },
                    |_surf, _states, _loc| true,
                );
                if drew_any_shm {
                    let b_col = if summary.urgent {
                        urgent_col
                    } else if wm.focused_window_id == Some(summary.id) {
                        focused_col
                    } else {
                        unfocused_col
                    };
                    fb.stroke_rect(
                        Rect {
                            x: win_x.saturating_mul(out_scale_i32),
                            y: win_y.saturating_mul(out_scale_i32),
                            width: summary.geometry.width.saturating_mul(out_scale),
                            height: summary.geometry.height.saturating_mul(out_scale),
                        },
                        border_px,
                        b_col,
                    );
                }
            }
        }

        self.composite_x11_shm_windows(
            fb,
            &wm,
            active_tags,
            out_scale,
            border_px,
            (focused_col, unfocused_col, urgent_col),
        );
        self.blit_layer_bar(fb, out_scale);
        self.composite_popups_shm(fb, out_scale);
        self.blit_free_layers(fb, true);

        if draw_cursor {
            let (cursor_x, cursor_y, cursor_scale) = self.physical_cursor_geometry();
            fb.draw_cursor(cursor_x, cursor_y, cursor_scale);
        }
    }

    /// Draws `wl_shm` popup surfaces (menus) on top of everything, clipped only to the output.
    fn composite_popups_shm(&self, fb: &mut crate::headless_render::Framebuffer, out_scale: u32) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let clip = Rect {
            x: 0,
            y: 0,
            width: self.output_size.0.saturating_mul(out_scale),
            height: self.output_size.1.saturating_mul(out_scale),
        };
        for (surf, loc) in self.popup_surface_tree_locs() {
            if let Some(buf) = self.shm_for(&surf.id()) {
                let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
                fb.blit_rgba_scaled_clipped(
                    loc.x.saturating_mul(out_scale_i32),
                    loc.y.saturating_mul(out_scale_i32),
                    buf.width,
                    buf.height,
                    &buf.rgba,
                    blit_scale,
                    clip,
                );
            }
        }
    }

    fn composite_x11_shm_windows(
        &self,
        fb: &mut crate::headless_render::Framebuffer,
        wm: &WmState,
        active_tags: u16,
        out_scale: u32,
        border_px: u32,
        border_cols: (RgbaColor, RgbaColor, RgbaColor),
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let (focused_col, unfocused_col, urgent_col) = border_cols;
        for want_floating in [false, true] {
            for x11 in self.x11_windows.values() {
                let Some(win_id) = x11.window_id else {
                    continue;
                };
                let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) else {
                    continue;
                };
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let Some(wl) = x11.surface.wl_surface() else {
                    continue;
                };
                let Some(buf) = self.shm_for(&wl.id()) else {
                    continue;
                };
                let phys_x = summary.geometry.x.saturating_mul(out_scale_i32);
                let phys_y = summary.geometry.y.saturating_mul(out_scale_i32);
                let win_clip = Rect {
                    x: phys_x,
                    y: phys_y,
                    width: summary.geometry.width.saturating_mul(out_scale),
                    height: summary.geometry.height.saturating_mul(out_scale),
                };
                let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
                fb.blit_rgba_scaled_clipped(
                    phys_x, phys_y, buf.width, buf.height, &buf.rgba, blit_scale, win_clip,
                );
                let b_col = if summary.urgent {
                    urgent_col
                } else if wm.focused_window_id == Some(summary.id) {
                    focused_col
                } else {
                    unfocused_col
                };
                fb.stroke_rect(win_clip, border_px, b_col);
            }
        }
        for x11 in self.x11_windows.values() {
            if !x11.override_redirect || !x11.surface.is_mapped() {
                continue;
            }
            let Some(wl) = x11.surface.wl_surface() else {
                continue;
            };
            let Some(buf) = self.shm_for(&wl.id()) else {
                continue;
            };
            let geo = x11.surface.geometry();
            let phys_x = geo.loc.x.saturating_mul(out_scale_i32);
            let phys_y = geo.loc.y.saturating_mul(out_scale_i32);
            let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
            fb.blit_rgba_scaled(phys_x, phys_y, buf.width, buf.height, &buf.rgba, blit_scale);
        }
    }

    fn blit_layer_bar(&self, fb: &mut crate::headless_render::Framebuffer, out_scale: u32) {
        if let Some(bar_buf) = self.latest_layer_shm_buffer() {
            let blit_scale = (out_scale / bar_buf.buffer_scale.max(1)).max(1);
            let bar_y = match self.core.config().bar.edge {
                BarEdge::Top => 0,
                BarEdge::Bottom => i32::try_from(
                    fb.height()
                        .saturating_sub(bar_buf.height.saturating_mul(blit_scale)),
                )
                .unwrap_or(0),
            };
            fb.blit_rgba_scaled(
                0,
                bar_y,
                bar_buf.width,
                bar_buf.height,
                &bar_buf.rgba,
                blit_scale,
            );
        }
    }

    /// Full-output placement of the newest `ext-session-lock-v1` surface that holds a GPU
    /// `dmabuf` (e.g. `hyprlock`), or nothing if the lock client uses `wl_shm` / hasn't committed.
    fn collect_lock_surface_dmabuf(&self, out_scale: u32) -> Vec<DmabufSurfacePlacement> {
        let full_clip = Rectangle::new(
            Point::from((0, 0)),
            Size::from((
                i32::try_from(self.output_size.0.saturating_mul(out_scale)).unwrap_or(i32::MAX),
                i32::try_from(self.output_size.1.saturating_mul(out_scale)).unwrap_or(i32::MAX),
            )),
        );
        let mut placements = Vec::new();
        if let Some(lock) = self
            .lock_surfaces
            .iter()
            .rev()
            .find(|ls| self.dmabuf_buffers.contains_key(&ls.wl_surface().id()))
            && let Some(committed) = self.dmabuf_buffers.get(&lock.wl_surface().id())
        {
            let viewport = with_states(lock.wl_surface(), |states| {
                *states.cached_state.get::<ViewportCachedState>().current()
            });
            placements.push(build_dmabuf_placement(
                committed,
                viewport,
                Point::from((0, 0)),
                out_scale,
                full_clip,
            ));
        }
        placements
    }

    /// Collects all visible GPU `dmabuf` surfaces (including child subsurfaces in painter's
    /// order) and their window focus borders for zero-copy GLES scanout compositing.
    ///
    /// While `session_locked == true` this returns **only** the `ext-session-lock-v1` lock
    /// surface (GPU lock screens such as `hyprlock`), clipped to the full output, and never any
    /// window content (fail-closed privacy guarantee).
    #[must_use]
    pub fn collect_dmabuf_placements(
        &self,
    ) -> (Vec<DmabufSurfacePlacement>, Vec<WindowBorderOverlay>) {
        if self.dmabuf_buffers.is_empty() && !self.transaction_holds_dmabuf() {
            return (Vec::new(), Vec::new());
        }

        let out_scale = self.output_scale.max(1);
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);

        if self.session_locked {
            return (self.collect_lock_surface_dmabuf(out_scale), Vec::new());
        }
        let wm = self.presented_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let border_px = u32::from(self.core.config().theme.border_px).saturating_mul(out_scale);
        let (focused_col, unfocused_col, urgent_col) = self.border_colors();

        let mut placements = Vec::new();
        let mut borders = Vec::new();
        self.ghost_dmabuf_placements(
            active_tags,
            out_scale,
            (border_px, unfocused_col),
            &mut placements,
            &mut borders,
        );

        for want_floating in [false, true] {
            for (tracked, summary) in self.toplevels_in_stack_order(&wm) {
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let win_x = summary.geometry.x;
                let win_y = summary.geometry.y;
                let geo_off = xdg_geometry_offset(&tracked.surface);
                let surf_origin = Point::<i32, Logical>::from((
                    win_x.saturating_sub(geo_off.x),
                    win_y.saturating_sub(geo_off.y),
                ));
                let win_clip = Rectangle::new(
                    Point::from((
                        win_x.saturating_mul(out_scale_i32),
                        win_y.saturating_mul(out_scale_i32),
                    )),
                    Size::from((
                        i32::try_from(summary.geometry.width.saturating_mul(out_scale))
                            .unwrap_or(1),
                        i32::try_from(summary.geometry.height.saturating_mul(out_scale))
                            .unwrap_or(1),
                    )),
                );
                let mut has_dmabuf = false;

                with_surface_tree_upward(
                    tracked.surface.wl_surface(),
                    surf_origin,
                    |_surf, states, parent_loc| {
                        TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
                    },
                    |surf, states, parent_loc| {
                        let loc = *parent_loc + subsurface_loc(states);
                        if let Some(committed) = self.dmabuf_for(&surf.id()) {
                            let viewport =
                                *states.cached_state.get::<ViewportCachedState>().current();
                            placements.push(build_dmabuf_placement(
                                committed, viewport, loc, out_scale, win_clip,
                            ));
                            has_dmabuf = true;
                        }
                    },
                    |_surf, _states, _loc| true,
                );

                if has_dmabuf {
                    let b_col = if summary.urgent {
                        urgent_col
                    } else if wm.focused_window_id == Some(summary.id) {
                        focused_col
                    } else {
                        unfocused_col
                    };
                    borders.push(WindowBorderOverlay {
                        rect: Rect {
                            x: win_x.saturating_mul(out_scale_i32),
                            y: win_y.saturating_mul(out_scale_i32),
                            width: summary.geometry.width.saturating_mul(out_scale),
                            height: summary.geometry.height.saturating_mul(out_scale),
                        },
                        thickness: border_px,
                        color: b_col,
                    });
                }
            }
        }

        self.collect_x11_dmabufs(
            &wm,
            active_tags,
            out_scale,
            border_px,
            (focused_col, unfocused_col, urgent_col),
            &mut placements,
            &mut borders,
        );
        self.collect_popup_dmabufs(out_scale, &mut placements);
        (placements, borders)
    }

    /// Appends `wl_shm` popup surfaces (menus) so they draw above GPU windows too.
    fn collect_popup_shm_overlays<'a>(
        &'a self,
        out_scale: u32,
        placements: &mut Vec<FloatingShmPlacement<'a>>,
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let clip = self.output_clip_physical();
        for (surf, loc) in self.popup_surface_tree_locs() {
            if let Some(buf) = self.shm_for(&surf.id()) {
                let (phys_w, phys_h) = shm_physical_size(&surf, buf, out_scale);
                placements.push(FloatingShmPlacement {
                    surface_id: surf.id(),
                    buffer: buf,
                    phys_x: loc.x.saturating_mul(out_scale_i32),
                    phys_y: loc.y.saturating_mul(out_scale_i32),
                    phys_w,
                    phys_h,
                    clip_rect: clip,
                });
            }
        }
    }

    /// Appends GPU `dmabuf` popup surfaces (menus) on top, clipped only to the output.
    fn collect_popup_dmabufs(&self, out_scale: u32, placements: &mut Vec<DmabufSurfacePlacement>) {
        let clip = self.output_clip_physical();
        for (surf, loc) in self.popup_surface_tree_locs() {
            if let Some(committed) = self.dmabuf_for(&surf.id()) {
                let viewport = with_states(&surf, |states| {
                    *states.cached_state.get::<ViewportCachedState>().current()
                });
                placements.push(build_dmabuf_placement(
                    committed, viewport, loc, out_scale, clip,
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_x11_dmabufs(
        &self,
        wm: &WmState,
        active_tags: u16,
        out_scale: u32,
        border_px: u32,
        border_cols: (RgbaColor, RgbaColor, RgbaColor),
        placements: &mut Vec<DmabufSurfacePlacement>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let (focused_col, unfocused_col, urgent_col) = border_cols;
        for want_floating in [false, true] {
            for x11 in self.x11_windows.values() {
                let Some(win_id) = x11.window_id else {
                    continue;
                };
                let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) else {
                    continue;
                };
                if summary.floating != want_floating || (summary.tag_mask & active_tags) == 0 {
                    continue;
                }
                let Some(wl) = x11.surface.wl_surface() else {
                    continue;
                };
                let Some(committed) = self.dmabuf_for(&wl.id()) else {
                    continue;
                };
                let win_clip = Rectangle::new(
                    Point::from((
                        summary.geometry.x.saturating_mul(out_scale_i32),
                        summary.geometry.y.saturating_mul(out_scale_i32),
                    )),
                    Size::from((
                        i32::try_from(summary.geometry.width.saturating_mul(out_scale))
                            .unwrap_or(1),
                        i32::try_from(summary.geometry.height.saturating_mul(out_scale))
                            .unwrap_or(1),
                    )),
                );
                let viewport = with_states(&wl, |s| {
                    *s.cached_state.get::<ViewportCachedState>().current()
                });
                placements.push(build_dmabuf_placement(
                    committed,
                    viewport,
                    Point::from((summary.geometry.x, summary.geometry.y)),
                    out_scale,
                    win_clip,
                ));
                let b_col = if summary.urgent {
                    urgent_col
                } else if wm.focused_window_id == Some(summary.id) {
                    focused_col
                } else {
                    unfocused_col
                };
                borders.push(WindowBorderOverlay {
                    rect: Rect {
                        x: summary.geometry.x.saturating_mul(out_scale_i32),
                        y: summary.geometry.y.saturating_mul(out_scale_i32),
                        width: summary.geometry.width.saturating_mul(out_scale),
                        height: summary.geometry.height.saturating_mul(out_scale),
                    },
                    thickness: border_px,
                    color: b_col,
                });
            }
        }
        for x11 in self.x11_windows.values() {
            if !x11.override_redirect || !x11.surface.is_mapped() {
                continue;
            }
            let Some(wl) = x11.surface.wl_surface() else {
                continue;
            };
            let Some(committed) = self.dmabuf_for(&wl.id()) else {
                continue;
            };
            let geo = x11.surface.geometry();
            let clip = Rectangle::new(
                Point::from((
                    geo.loc.x.saturating_mul(out_scale_i32),
                    geo.loc.y.saturating_mul(out_scale_i32),
                )),
                Size::from((
                    geo.size.w.max(1).saturating_mul(out_scale_i32),
                    geo.size.h.max(1).saturating_mul(out_scale_i32),
                )),
            );
            let viewport = with_states(&wl, |s| {
                *s.cached_state.get::<ViewportCachedState>().current()
            });
            placements.push(build_dmabuf_placement(
                committed, viewport, geo.loc, out_scale, clip,
            ));
        }
    }

    /// Collects visible floating `wl_shm` surfaces (for example the centered `Super+R`
    /// `trellis-launcher` window) so multi-pass GLES compositing draws them above GPU `dmabuf`
    /// windows.
    #[must_use]
    pub fn collect_floating_shm_overlays(
        &self,
    ) -> (Vec<FloatingShmPlacement<'_>>, Vec<WindowBorderOverlay>) {
        if self.session_locked {
            return (Vec::new(), Vec::new());
        }
        let out_scale = self.output_scale.max(1);
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let wm = self.presented_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let border_px = u32::from(self.core.config().theme.border_px).saturating_mul(out_scale);
        let (focused_col, unfocused_col, urgent_col) = self.border_colors();

        let mut placements = Vec::new();
        let mut borders = Vec::new();

        for (tracked, summary) in self.toplevels_in_stack_order(&wm) {
            if !summary.floating || (summary.tag_mask & active_tags) == 0 {
                continue;
            }
            let win_x = summary.geometry.x;
            let win_y = summary.geometry.y;
            let geo_off = xdg_geometry_offset(&tracked.surface);
            let surf_origin = Point::<i32, Logical>::from((
                win_x.saturating_sub(geo_off.x),
                win_y.saturating_sub(geo_off.y),
            ));
            let win_clip = Rectangle::new(
                Point::from((
                    win_x.saturating_mul(out_scale_i32),
                    win_y.saturating_mul(out_scale_i32),
                )),
                Size::from((
                    i32::try_from(summary.geometry.width.saturating_mul(out_scale)).unwrap_or(1),
                    i32::try_from(summary.geometry.height.saturating_mul(out_scale)).unwrap_or(1),
                )),
            );
            let mut drew_any = false;
            with_surface_tree_upward(
                tracked.surface.wl_surface(),
                surf_origin,
                |_surf, states, parent_loc| {
                    TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
                },
                |surf, states, parent_loc| {
                    let loc = *parent_loc + subsurface_loc(states);
                    if let Some(buf) = self.shm_for(&surf.id()) {
                        let (phys_w, phys_h) =
                            shm_physical_size_from_states(states, buf, out_scale);
                        placements.push(FloatingShmPlacement {
                            surface_id: surf.id(),
                            buffer: buf,
                            phys_x: loc.x.saturating_mul(out_scale_i32),
                            phys_y: loc.y.saturating_mul(out_scale_i32),
                            phys_w,
                            phys_h,
                            clip_rect: win_clip,
                        });
                        drew_any = true;
                    }
                },
                |_surf, _states, _loc| true,
            );
            if drew_any {
                let b_col = if summary.urgent {
                    urgent_col
                } else if wm.focused_window_id == Some(summary.id) {
                    focused_col
                } else {
                    unfocused_col
                };
                borders.push(WindowBorderOverlay {
                    rect: Rect {
                        x: win_x.saturating_mul(out_scale_i32),
                        y: win_y.saturating_mul(out_scale_i32),
                        width: summary.geometry.width.saturating_mul(out_scale),
                        height: summary.geometry.height.saturating_mul(out_scale),
                    },
                    thickness: border_px,
                    color: b_col,
                });
            }
        }
        self.collect_x11_floating_shm_overlays(
            &wm,
            active_tags,
            out_scale,
            border_px,
            (focused_col, unfocused_col, urgent_col),
            &mut placements,
            &mut borders,
        );
        self.collect_popup_shm_overlays(out_scale, &mut placements);
        // `top`/`overlay` layer surfaces other than the bar (the `Super+R` menu) go on top.
        placements.extend(self.free_layer_placements(true));
        (placements, borders)
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_x11_floating_shm_overlays<'a>(
        &'a self,
        wm: &WmState,
        active_tags: u16,
        out_scale: u32,
        border_px: u32,
        border_cols: (RgbaColor, RgbaColor, RgbaColor),
        placements: &mut Vec<FloatingShmPlacement<'a>>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let (focused_col, unfocused_col, urgent_col) = border_cols;
        for x11 in self.x11_windows.values() {
            let Some(wl) = x11.surface.wl_surface() else {
                continue;
            };
            let Some(buf) = self.shm_for(&wl.id()) else {
                continue;
            };
            let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
            if x11.override_redirect && x11.surface.is_mapped() {
                let geo = x11.surface.geometry();
                let phys_x = geo.loc.x.saturating_mul(out_scale_i32);
                let phys_y = geo.loc.y.saturating_mul(out_scale_i32);
                let phys_w = buf.width.saturating_mul(blit_scale);
                let phys_h = buf.height.saturating_mul(blit_scale);
                placements.push(FloatingShmPlacement {
                    surface_id: wl.id(),
                    buffer: buf,
                    phys_x,
                    phys_y,
                    phys_w,
                    phys_h,
                    clip_rect: Rectangle::new(
                        Point::from((phys_x, phys_y)),
                        Size::from((
                            i32::try_from(phys_w).unwrap_or(1),
                            i32::try_from(phys_h).unwrap_or(1),
                        )),
                    ),
                });
            } else if let Some(win_id) = x11.window_id
                && let Some(summary) = wm.windows.iter().find(|w| w.id == win_id)
                && summary.floating
                && (summary.tag_mask & active_tags) != 0
            {
                let phys_x = summary.geometry.x.saturating_mul(out_scale_i32);
                let phys_y = summary.geometry.y.saturating_mul(out_scale_i32);
                let win_clip = Rectangle::new(
                    Point::from((phys_x, phys_y)),
                    Size::from((
                        i32::try_from(summary.geometry.width.saturating_mul(out_scale))
                            .unwrap_or(1),
                        i32::try_from(summary.geometry.height.saturating_mul(out_scale))
                            .unwrap_or(1),
                    )),
                );
                placements.push(FloatingShmPlacement {
                    surface_id: wl.id(),
                    buffer: buf,
                    phys_x,
                    phys_y,
                    phys_w: buf.width.saturating_mul(blit_scale),
                    phys_h: buf.height.saturating_mul(blit_scale),
                    clip_rect: win_clip,
                });
                let b_col = if summary.urgent {
                    urgent_col
                } else if wm.focused_window_id == Some(summary.id) {
                    focused_col
                } else {
                    unfocused_col
                };
                borders.push(WindowBorderOverlay {
                    rect: Rect {
                        x: phys_x,
                        y: phys_y,
                        width: summary.geometry.width.saturating_mul(out_scale),
                        height: summary.geometry.height.saturating_mul(out_scale),
                    },
                    thickness: border_px,
                    color: b_col,
                });
            }
        }
    }

    /// Returns `true` if `surface_id` currently owns a captured `wl_shm` buffer (used to prune
    /// stale entries from the GPU SHM texture cache).
    #[must_use]
    pub fn has_shm_buffer(&self, surface_id: &ObjectId) -> bool {
        self.shm_buffers.contains_key(surface_id) || self.transaction_keeps_surface(surface_id)
    }

    /// Collects all visible `wl_shm` client surfaces (tiled windows, `wlr-layer-shell` bar,
    /// floating windows, popups, X11 menus, or the lock surface while locked) for per-surface
    /// cached GPU rendering in `gles_composite`.
    #[must_use]
    pub fn collect_shm_scene_placements(&self) -> ShmScenePlacements<'_> {
        let mut scene = ShmScenePlacements::default();
        let out_scale = self.output_scale.max(1);

        if self.session_locked {
            if let Some((ls, buf)) = self.lock_surfaces.iter().rev().find_map(|ls| {
                self.shm_buffers
                    .get(&ls.wl_surface().id())
                    .map(|buf| (ls, buf))
            }) {
                let (phys_w, phys_h) = shm_physical_size(ls.wl_surface(), buf, out_scale);
                scene.tiled.push(FloatingShmPlacement {
                    surface_id: ls.wl_surface().id(),
                    buffer: buf,
                    phys_x: 0,
                    phys_y: 0,
                    phys_w,
                    phys_h,
                    clip_rect: self.output_clip_physical(),
                });
            }
            return scene;
        }

        let wm = self.presented_wm_state();
        let active_tags = wm.outputs.first().map_or(1_u16, |o| o.selected_tags);
        let border_px = u32::from(self.core.config().theme.border_px).saturating_mul(out_scale);
        let border_cols = self.border_colors();

        // `background`/`bottom` layer surfaces other than the bar, under every window.
        scene.tiled.extend(self.free_layer_placements(false));

        // Closed windows' last frames while a layout transaction is pending.
        self.ghost_shm_placements(
            active_tags,
            out_scale,
            (border_px, border_cols.1),
            &mut scene.tiled,
            &mut scene.tiled_borders,
        );

        // Tiled Wayland `wl_shm` windows.
        self.collect_wayland_tiled_shm_overlays(
            &wm,
            active_tags,
            out_scale,
            border_px,
            border_cols,
            &mut scene.tiled,
            &mut scene.tiled_borders,
        );

        // Tiled X11 `wl_shm` windows.
        self.collect_x11_tiled_shm_overlays(
            &wm,
            active_tags,
            out_scale,
            border_px,
            border_cols,
            &mut scene.tiled,
            &mut scene.tiled_borders,
        );

        // `wlr-layer-shell` bar (`trellis-shell`).
        if let Some((bar_id, bar_buf)) = self
            .layer_surfaces
            .iter()
            .rev()
            .filter(|ls| layer_shell::is_trellis_bar(ls))
            .find_map(|ls| {
                let id = ls.wl_surface().id();
                self.shm_buffers.get(&id).map(|b| (id, b))
            })
        {
            let blit_scale = (out_scale / bar_buf.buffer_scale.max(1)).max(1);
            let phys_w = bar_buf.width.saturating_mul(blit_scale);
            let phys_h = bar_buf.height.saturating_mul(blit_scale);
            let out_phys_h = self.output_size.1.saturating_mul(out_scale);
            let bar_y = match self.core.config().bar.edge {
                BarEdge::Top => 0,
                BarEdge::Bottom => i32::try_from(out_phys_h.saturating_sub(phys_h)).unwrap_or(0),
            };
            scene.layer_bar = Some(FloatingShmPlacement {
                surface_id: bar_id,
                buffer: bar_buf,
                phys_x: 0,
                phys_y: bar_y,
                phys_w,
                phys_h,
                clip_rect: self.output_clip_physical(),
            });
        }

        // Floating `wl_shm` windows, `xdg_popup` menus, and X11 override-redirect menus.
        let (floating, floating_borders) = self.collect_floating_shm_overlays();
        scene.floating = floating;
        scene.floating_borders = floating_borders;
        scene
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_wayland_tiled_shm_overlays<'a>(
        &'a self,
        wm: &WmState,
        active_tags: u16,
        out_scale: u32,
        border_px: u32,
        (focused_col, unfocused_col, urgent_col): (RgbaColor, RgbaColor, RgbaColor),
        placements: &mut Vec<FloatingShmPlacement<'a>>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        for (tracked, summary) in self.toplevels_in_stack_order(wm) {
            if summary.floating || (summary.tag_mask & active_tags) == 0 {
                continue;
            }
            let win_x = summary.geometry.x;
            let win_y = summary.geometry.y;
            let geo_off = xdg_geometry_offset(&tracked.surface);
            let surf_origin = Point::<i32, Logical>::from((
                win_x.saturating_sub(geo_off.x),
                win_y.saturating_sub(geo_off.y),
            ));
            let win_clip = Rectangle::new(
                Point::from((
                    win_x.saturating_mul(out_scale_i32),
                    win_y.saturating_mul(out_scale_i32),
                )),
                Size::from((
                    i32::try_from(summary.geometry.width.saturating_mul(out_scale)).unwrap_or(1),
                    i32::try_from(summary.geometry.height.saturating_mul(out_scale)).unwrap_or(1),
                )),
            );
            let mut drew_any = false;
            with_surface_tree_upward(
                tracked.surface.wl_surface(),
                surf_origin,
                |_surf, states, parent_loc| {
                    TraversalAction::DoChildren(*parent_loc + subsurface_loc(states))
                },
                |surf, states, parent_loc| {
                    let loc = *parent_loc + subsurface_loc(states);
                    if let Some(buf) = self.shm_for(&surf.id()) {
                        let (phys_w, phys_h) =
                            shm_physical_size_from_states(states, buf, out_scale);
                        placements.push(FloatingShmPlacement {
                            surface_id: surf.id(),
                            buffer: buf,
                            phys_x: loc.x.saturating_mul(out_scale_i32),
                            phys_y: loc.y.saturating_mul(out_scale_i32),
                            phys_w,
                            phys_h,
                            clip_rect: win_clip,
                        });
                        drew_any = true;
                    }
                },
                |_surf, _states, _loc| true,
            );
            if drew_any {
                let b_col = if summary.urgent {
                    urgent_col
                } else if wm.focused_window_id == Some(summary.id) {
                    focused_col
                } else {
                    unfocused_col
                };
                borders.push(WindowBorderOverlay {
                    rect: Rect {
                        x: win_x.saturating_mul(out_scale_i32),
                        y: win_y.saturating_mul(out_scale_i32),
                        width: summary.geometry.width.saturating_mul(out_scale),
                        height: summary.geometry.height.saturating_mul(out_scale),
                    },
                    thickness: border_px,
                    color: b_col,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_x11_tiled_shm_overlays<'a>(
        &'a self,
        wm: &WmState,
        active_tags: u16,
        out_scale: u32,
        border_px: u32,
        border_cols: (RgbaColor, RgbaColor, RgbaColor),
        placements: &mut Vec<FloatingShmPlacement<'a>>,
        borders: &mut Vec<WindowBorderOverlay>,
    ) {
        let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        let (focused_col, unfocused_col, urgent_col) = border_cols;
        for x11 in self.x11_windows.values() {
            let Some(win_id) = x11.window_id else {
                continue;
            };
            let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) else {
                continue;
            };
            if summary.floating || (summary.tag_mask & active_tags) == 0 {
                continue;
            }
            let Some(wl) = x11.surface.wl_surface() else {
                continue;
            };
            let Some(buf) = self.shm_for(&wl.id()) else {
                continue;
            };
            let phys_x = summary.geometry.x.saturating_mul(out_scale_i32);
            let phys_y = summary.geometry.y.saturating_mul(out_scale_i32);
            let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
            let win_clip = Rectangle::new(
                Point::from((phys_x, phys_y)),
                Size::from((
                    i32::try_from(summary.geometry.width.saturating_mul(out_scale)).unwrap_or(1),
                    i32::try_from(summary.geometry.height.saturating_mul(out_scale)).unwrap_or(1),
                )),
            );
            placements.push(FloatingShmPlacement {
                surface_id: wl.id(),
                buffer: buf,
                phys_x,
                phys_y,
                phys_w: buf.width.saturating_mul(blit_scale),
                phys_h: buf.height.saturating_mul(blit_scale),
                clip_rect: win_clip,
            });
            let b_col = if summary.urgent {
                urgent_col
            } else if wm.focused_window_id == Some(summary.id) {
                focused_col
            } else {
                unfocused_col
            };
            borders.push(WindowBorderOverlay {
                rect: Rect {
                    x: phys_x,
                    y: phys_y,
                    width: summary.geometry.width.saturating_mul(out_scale),
                    height: summary.geometry.height.saturating_mul(out_scale),
                },
                thickness: border_px,
                color: b_col,
            });
        }
    }

    /// Computes physical `(cursor_x, cursor_y, cursor_scale)` for the software pointer arrow.
    #[must_use]
    pub fn physical_cursor_geometry(&self) -> (i32, i32, u32) {
        let out_scale = self.output_scale.max(1);
        let cursor_scale = if out_scale >= 2 {
            out_scale.saturating_add(1)
        } else if self.output_size.1 >= 1440 {
            3
        } else {
            2
        };
        let scaled_ptr_x = (self.pointer_pos.0 * f64::from(out_scale)).floor();
        let scaled_ptr_y = (self.pointer_pos.1 * f64::from(out_scale)).floor();
        let cursor_x = format!("{scaled_ptr_x:.0}").parse::<i32>().unwrap_or(0);
        let cursor_y = format!("{scaled_ptr_y:.0}").parse::<i32>().unwrap_or(0);
        (cursor_x, cursor_y, cursor_scale)
    }

    /// Renders a tiny transparent RGBA cursor sprite (`(sprite_fb, phys_x, phys_y)`) for GPU
    /// overlay compositing on top of `dmabuf` windows.
    #[must_use]
    pub fn render_cursor_sprite(&self) -> (crate::headless_render::Framebuffer, i32, i32) {
        let (cursor_x, cursor_y, cursor_scale) = self.physical_cursor_geometry();
        let sprite_w = 12_u32.saturating_mul(cursor_scale).max(16);
        let sprite_h = 16_u32.saturating_mul(cursor_scale).max(16);
        let mut sprite = crate::headless_render::Framebuffer::new(
            sprite_w,
            sprite_h,
            RgbaColor {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
        );
        sprite.draw_cursor(0, 0, cursor_scale);
        (sprite, cursor_x, cursor_y)
    }

    fn recompute_layer_insets(&mut self) {
        if self.layer_surfaces.is_empty() {
            self.core.set_output_insets(DEFAULT_HEADLESS_OUTPUT, None);
            self.push_all_toplevel_configures();
            return;
        }

        let mut insets = OutputInsets::default();
        for ls in &self.layer_surfaces {
            let inset = layer_shell::surface_inset(ls);
            insets.top = insets.top.saturating_add(inset.top);
            insets.bottom = insets.bottom.saturating_add(inset.bottom);
            insets.left = insets.left.saturating_add(inset.left);
            insets.right = insets.right.saturating_add(inset.right);
        }

        self.core
            .set_output_insets(DEFAULT_HEADLESS_OUTPUT, Some(insets));
        self.push_all_toplevel_configures();
        // A changed zone moves the area the other layer surfaces are laid out in.
        for ls in &self.layer_surfaces {
            if !layer_shell::is_trellis_bar(ls) {
                self.reconfigure_free_layer(ls);
            }
        }
    }
}

fn subsurface_loc(states: &smithay::wayland::compositor::SurfaceData) -> Point<i32, Logical> {
    states
        .cached_state
        .get::<SubsurfaceCachedState>()
        .current()
        .location
}

fn xdg_geometry_offset(surface: &ToplevelSurface) -> Point<i32, Logical> {
    with_states(surface.wl_surface(), |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
            .map_or_else(|| Point::from((0, 0)), |rect| rect.loc)
    })
}

fn build_dmabuf_placement(
    committed: &CommittedDmabuf,
    viewport: ViewportCachedState,
    loc: Point<i32, Logical>,
    out_scale: u32,
    clip_rect: Rectangle<i32, Physical>,
) -> DmabufSurfacePlacement {
    let out_scale_i32 = i32::try_from(out_scale).unwrap_or(1);
    let buf_size = committed.dmabuf.size();
    let buf_w = u32::try_from(buf_size.w).unwrap_or(1).max(1);
    let buf_h = u32::try_from(buf_size.h).unwrap_or(1).max(1);
    let b_scale = committed.buffer_scale.max(1);

    let (phys_w, phys_h) = if let Some(vp_size) = viewport.size()
        && vp_size.w > 0
        && vp_size.h > 0
    {
        (
            u32::try_from(vp_size.w)
                .unwrap_or(1)
                .saturating_mul(out_scale)
                .max(1),
            u32::try_from(vp_size.h)
                .unwrap_or(1)
                .saturating_mul(out_scale)
                .max(1),
        )
    } else {
        (
            buf_w
                .saturating_mul(out_scale)
                .checked_div(b_scale)
                .unwrap_or(buf_w)
                .max(1),
            buf_h
                .saturating_mul(out_scale)
                .checked_div(b_scale)
                .unwrap_or(buf_h)
                .max(1),
        )
    };

    let b_scale_f = f64::from(b_scale);
    let src_rect = viewport.src.and_then(|src| {
        if src.size.w > 0.0 && src.size.h > 0.0 {
            Some(Rectangle::new(
                Point::from((src.loc.x * b_scale_f, src.loc.y * b_scale_f)),
                Size::from((src.size.w * b_scale_f, src.size.h * b_scale_f)),
            ))
        } else {
            None
        }
    });

    DmabufSurfacePlacement {
        dmabuf: committed.dmabuf.clone(),
        src_rect,
        phys_x: loc.x.saturating_mul(out_scale_i32),
        phys_y: loc.y.saturating_mul(out_scale_i32),
        phys_w,
        phys_h,
        clip_rect,
    }
}

/// On-screen physical size of a `wl_shm` surface when the caller already holds `states`
/// (for example inside `with_surface_tree_upward`, where calling `with_states` would deadlock).
fn shm_physical_size_from_states(
    states: &SurfaceData,
    buf: &CapturedShmBuffer,
    out_scale: u32,
) -> (u32, u32) {
    let viewport = *states.cached_state.get::<ViewportCachedState>().current();
    if let Some(dst) = viewport.size()
        && dst.w > 0
        && dst.h > 0
    {
        return (
            u32::try_from(dst.w)
                .unwrap_or(1)
                .saturating_mul(out_scale)
                .max(1),
            u32::try_from(dst.h)
                .unwrap_or(1)
                .saturating_mul(out_scale)
                .max(1),
        );
    }
    let blit_scale = (out_scale / buf.buffer_scale.max(1)).max(1);
    (
        buf.width.saturating_mul(blit_scale),
        buf.height.saturating_mul(blit_scale),
    )
}

/// On-screen physical size of a `wl_shm` surface: its `wp_viewport` destination if set (e.g.
/// Firefox menu content: a 2x buffer at scale 1 with a logical destination), otherwise
/// buffer size x (output scale / buffer scale). The GPU overlay pass scales to this size.
///
/// Must NOT be called from inside `with_surface_tree_upward` or `with_states` on `surf`
/// (use [`shm_physical_size_from_states`] there instead to avoid a re-entrant mutex deadlock).
fn shm_physical_size(surf: &WlSurface, buf: &CapturedShmBuffer, out_scale: u32) -> (u32, u32) {
    with_states(surf, |states| {
        shm_physical_size_from_states(states, buf, out_scale)
    })
}

fn fire_surface_tree_frame_callbacks(root: &WlSurface, time_ms: u32) {
    with_surface_tree_upward(
        root,
        (),
        |_surf, _states, ()| TraversalAction::DoChildren(()),
        |_surf, states, ()| {
            let callbacks = {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let cbs = std::mem::take(&mut attrs.current().frame_callbacks);
                drop(attrs);
                cbs
            };
            for cb in callbacks {
                cb.done(time_ms);
            }
        },
        |_surf, _states, ()| true,
    );
}

/// Largest accepted `wl_shm` buffer side (pixels).
const MAX_SHM_DIMENSION: usize = 16_384;
/// Largest accepted `wl_shm` buffer area: an 8K (7680x4320) frame with headroom.
const MAX_SHM_PIXELS: usize = 40_000_000;

fn capture_shm_buffer(buffer: &WlBuffer, buffer_scale: u32) -> Option<CapturedShmBuffer> {
    with_buffer_contents(buffer, |ptr, pool_len, data| {
        let width = usize::try_from(data.width).ok()?;
        let height = usize::try_from(data.height).ok()?;
        let stride = usize::try_from(data.stride).ok()?;
        let offset = usize::try_from(data.offset).ok()?;

        if width == 0 || height == 0 || stride < width.saturating_mul(4) {
            return None;
        }
        // Each commit copies the whole buffer into compositor memory, so refuse absurd sizes
        // (a client could otherwise make us allocate gigabytes per surface).
        if width > MAX_SHM_DIMENSION
            || height > MAX_SHM_DIMENSION
            || width.saturating_mul(height) > MAX_SHM_PIXELS
        {
            warn!(width, height, "ignoring oversized wl_shm buffer");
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
            buffer_scale: buffer_scale.max(1),
            revision: 0,
            rgba,
        })
    })
    .ok()
    .flatten()
}

impl BufferHandler for HeadlessWaylandState {
    fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
        self.dmabuf_buffers
            .retain(|_, committed| &committed.buffer != buffer);
    }
}

impl ShmHandler for HeadlessWaylandState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for HeadlessWaylandState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let size = dmabuf.size();
        if size.w <= 0 || size.h <= 0 {
            notifier.invalid_dimensions();
            return;
        }
        if dmabuf.num_planes() == 0 {
            notifier.incomplete();
            return;
        }
        debug!(
            w = size.w,
            h = size.h,
            planes = dmabuf.num_planes(),
            format = ?dmabuf.format(),
            "imported zwp_linux_dmabuf_v1 buffer"
        );
        let _ = notifier.successful::<Self>();
    }
}

impl OutputHandler for HeadlessWaylandState {}

impl HeadlessWaylandState {
    fn ingest_surface_tree_buffers(&mut self, root: &WlSurface) {
        let scale_i32 = i32::try_from(self.output_scale.max(1)).unwrap_or(1);
        let mut updates: Vec<(ObjectId, Option<BufferAssignment>, u32)> = Vec::new();
        with_surface_tree_upward(
            root,
            (),
            |_surf, _states, ()| TraversalAction::DoChildren(()),
            |surf, states, ()| {
                self.output.enter(surf);
                send_surface_state(surf, states, scale_i32, Transform::Normal);
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let current = attrs.current();
                let b_scale = u32::try_from(current.buffer_scale)
                    .ok()
                    .filter(|&s| s >= 1)
                    .unwrap_or(1);
                let assignment = current.buffer.take();
                drop(attrs);
                if assignment.is_some() {
                    updates.push((surf.id(), assignment, b_scale));
                }
            },
            |_surf, _states, ()| true,
        );

        // A transaction member keeps showing what it had when the transaction started.
        let member = !updates.is_empty()
            && self.layout_txn.is_pending()
            && self
                .window_id_for_surface_tree(root)
                .is_some_and(|id| self.layout_txn.is_member(id));
        for (surf_id, attached, buffer_scale) in updates {
            if member {
                self.save_member_buffer(&surf_id);
            }
            match attached {
                Some(BufferAssignment::NewBuffer(buf)) => {
                    if let Ok(dmabuf) = get_dmabuf(&buf) {
                        let dmabuf_clone = dmabuf.clone();
                        let _ = self.shm_buffers.remove(&surf_id);
                        let replaced = self.dmabuf_buffers.insert(
                            surf_id,
                            CommittedDmabuf {
                                dmabuf: dmabuf_clone,
                                buffer: buf,
                                buffer_scale,
                            },
                        );
                        if let Some(old) = replaced {
                            // A new frame of an existing GPU surface: only the GPU passes need
                            // to run again; the CPU base frame is unchanged.
                            self.retire_dmabuf(old.buffer);
                            self.redraw_hints.gpu = true;
                        } else {
                            // First buffer of this surface: it may change what the base shows.
                            self.surface_dirty = true;
                        }
                    } else {
                        if let Some(old) = self.dmabuf_buffers.remove(&surf_id) {
                            self.retire_dmabuf(old.buffer);
                        }
                        if let Some(mut captured) = capture_shm_buffer(&buf, buffer_scale) {
                            self.next_shm_revision = self.next_shm_revision.wrapping_add(1).max(1);
                            captured.revision = self.next_shm_revision;
                            self.shm_buffers.insert(surf_id, captured);
                            // Per-surface GPU SHM texture cache uploads only this surface;
                            // the static CPU backdrop base never needs rebuilding on SHM commits.
                            self.redraw_hints.gpu = true;
                        }
                        buf.release();
                    }
                }
                Some(BufferAssignment::Removed) => {
                    let _ = self.shm_buffers.remove(&surf_id);
                    if let Some(old) = self.dmabuf_buffers.remove(&surf_id) {
                        self.retire_dmabuf(old.buffer);
                    }
                    self.redraw_hints.gpu = true;
                }
                None => {}
            }
        }
    }

    /// Maps a toplevel into [`CompositorCore`] at its initial commit, when its `app_id` and
    /// title are known, and sends its first configure.
    ///
    /// # Why at the initial commit (Rule #5 research; see `ATTRIBUTION.md`)
    /// xdg-shell asks clients to set up the role (title, `app_id`, size limits) and then make
    /// an initial commit with no buffer; the compositor answers that commit with the first
    /// `configure`. Mature compositors evaluate window rules there or later, never at
    /// `get_toplevel` (read in upstream source, 2026-12-23):
    /// - **`dwl`** (`dwl.c`): `createnotify` only attaches listeners; `commitnotify` runs
    ///   `applyrules` on the `initial_commit` and answers it with the first size; `mapnotify`
    ///   re-applies rules when the first buffer maps.
    /// - **niri** (`src/handlers/xdg_shell.rs`): `new_toplevel` stores the window in
    ///   `unmapped_windows`, outside the layout; `send_initial_configure` resolves the window
    ///   rules (deferred to an idle callback "in case the client sent some more info after the
    ///   initial commit") and sends the first configure.
    ///
    /// Trellis used to map at `get_toplevel`, before `set_app_id` arrived, so a rule-floated
    /// window (the `Super+N` note, the launcher) was first *tiled*: every tiled neighbour was
    /// configured to a smaller size and, one request later, back again. Terminals passed both
    /// sizes to their programs (`SIGWINCH` twice), so full-screen terminal UIs redrew at the
    /// wrong width and lost content behind the popup. Trellis now maps here, once, with the
    /// final floating decision, like niri; it still maps before the first buffer (unlike
    /// `dwl`/sway) because the layout has to exist to size the first configure.
    fn map_toplevel_on_initial_commit(&mut self, surface: ToplevelSurface) {
        self.clear_placeholders_if_present();
        let surf_id = surface.wl_surface().id();
        let (title, app_id) = read_toplevel_metadata(&surface);
        let pid = self
            .display_handle
            .get_client(surf_id.clone())
            .ok()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .map(|creds| creds.pid);
        let (may_focus, owner) = self.focus_on_map(pid, app_id.as_deref().unwrap_or_default());
        let pending_by_pid = pid.and_then(|pid| self.pending_restores.remove(&pid));
        let pending_restore = pending_by_pid.or_else(|| {
            app_id
                .as_deref()
                .and_then(|aid| self.take_pending_app_restore(aid))
        });
        let restored_now = pending_restore.is_some();
        if may_focus && !restored_now && owner.is_none() {
            // The user's own new window; one the AI opened leaves the chat panel the keyboard.
            self.release_on_demand_layer();
        }

        let window_id = self.core.map_window_with_focus(
            NewWindowSpec {
                app_id: app_id.unwrap_or_default(),
                title: title.unwrap_or_default(),
                initial_size: (640, 480),
                kind: WindowKind::Normal,
                parent_terminal_id: None,
            },
            may_focus && !restored_now,
        );
        self.note_window_owner(window_id, owner);
        self.toplevels.insert(
            surf_id,
            TrackedToplevel {
                window_id,
                surface,
                restored: restored_now,
            },
        );

        if let Some(restore) = pending_restore {
            self.core.apply_restored_window_placement(
                window_id,
                TagMask::from_raw(restore.tag_mask),
                restore.slot_index,
                restore.floating,
                restore.focused,
                restore.has_focused_peer,
            );
        } else {
            let _ = self.core.center_rule_floated_window(window_id);
            if may_focus {
                self.core.focus_window(Some(window_id));
            }
        }
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
    }

    /// Sends `toplevel` a configure now only if it is already mapped; an unmapped toplevel
    /// gets its pending state with the first configure at its initial commit.
    fn send_configure_if_mapped(&self, toplevel: &ToplevelSurface) {
        if self.toplevels.contains_key(&toplevel.wl_surface().id()) {
            toplevel.send_configure();
        }
    }

    /// Shows a change just made to [`Self::core`]: focus, client sizes, and the next frame.
    pub(crate) fn after_core_change(&mut self) {
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
    }

    pub(crate) fn purge_surface_tree_buffers(&mut self, root: &WlSurface) {
        let mut ids: Vec<ObjectId> = Vec::new();
        with_surface_tree_upward(
            root,
            (),
            |_surf, _states, ()| TraversalAction::DoChildren(()),
            |surf, _states, ()| {
                ids.push(surf.id());
            },
            |_surf, _states, ()| true,
        );
        for id in ids {
            let _ = self.shm_buffers.remove(&id);
            let _ = self.dmabuf_buffers.remove(&id);
            if let Some(layout_txn::SavedBuffer::Dmabuf(committed)) = self.saved_buffers.remove(&id)
            {
                self.retire_dmabuf(committed.buffer);
            }
        }
    }

    /// Takes a mapped toplevel out of the layout: its last frame becomes a closing snapshot
    /// if it was shown tiled, its buffers are freed, and the core unmaps it and relayouts.
    /// Returns its tracking entry, or `None` if `root` was not a mapped toplevel.
    fn remove_tracked_toplevel(&mut self, root: &WlSurface) -> Option<TrackedToplevel> {
        let id = root.id();
        if let Some(window_id) = self.toplevels.get(&id).map(|t| t.window_id) {
            self.ghost_closing_window(window_id, root);
        }
        self.purge_surface_tree_buffers(root);
        let removed = self.toplevels.remove(&id)?;
        self.core.unmap_window(removed.window_id);
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
        Some(removed)
    }

    /// Unmaps a mapped toplevel whose root surface commits a null buffer (xdg-shell: "attaching
    /// a null buffer to a toplevel unmaps the surface"). Call before the commit's buffers are
    /// ingested. Returns `true` if it unmapped one.
    ///
    /// The window leaves the layout like a closed one (its last frame stays in its tile until
    /// the layout transaction commits) and goes back to the unmapped toplevels, so its next
    /// commit is a fresh initial commit that maps it again with a new configure.
    ///
    /// # Why (found on hardware, 2026-12-23; Rule #5 research)
    /// `foot` closes a window by attaching a null buffer to its main surface, committing and
    /// doing a roundtrip, and only then destroying the `xdg_toplevel`
    /// (`wayland.c`, `wayl_win_destroy`). Trellis used to drop the buffer but keep the window
    /// tiled, so the DRM base frame's window card showed in its tile until the destroy, and
    /// by then there was no frame left for the closing snapshot, so the tile showed backdrop
    /// until the neighbour answered: a visible "flash to the default window" on every close.
    /// sway (`sway/desktop/xdg_shell.c`, `handle_unmap` → `view_unmap`, MIT) and niri
    /// (`src/handlers/compositor.rs`, unmap on a null-buffer commit, which starts its
    /// closing-window animation from a snapshot) both treat this commit as the window
    /// leaving the layout, and both keep its last frame on screen while the rest of the
    /// layout catches up; Trellis now does the same.
    fn unmap_toplevel_on_null_buffer(&mut self, root: &WlSurface) -> bool {
        let id = root.id();
        if !self.toplevels.contains_key(&id) {
            return false;
        }
        let removes_buffer = with_states(root, |states| {
            let mut attrs = states.cached_state.get::<SurfaceAttributes>();
            matches!(attrs.current().buffer, Some(BufferAssignment::Removed))
        });
        // A null buffer before the first one (Trellis maps at the initial commit, before
        // any buffer) unmaps nothing.
        let shows_buffer = self.shm_buffers.contains_key(&id)
            || self.dmabuf_buffers.contains_key(&id)
            || self.shm_for(&id).is_some()
            || self.dmabuf_for(&id).is_some();
        if !removes_buffer || !shows_buffer {
            return false;
        }
        let Some(tracked) = self.remove_tracked_toplevel(root) else {
            return false;
        };
        tracked.surface.reset_initial_configure_sent();
        self.unmapped_toplevels.insert(id, tracked.surface);
        true
    }

    /// Maps a new window into [`CompositorCore`], first consuming any pending post-reload
    /// restore matched by client `pid` (exact) or `app_id` (fallback), and placing the window
    /// back into its saved slot/tags. Used by the `XWayland` map path.
    ///
    /// Returns `(window_id, restored)`. When `restored` is `true` the saved focus has already
    /// been applied and callers must not steal focus.
    pub(crate) fn map_window_with_pending_restore(
        &mut self,
        spec: NewWindowSpec,
        pid: Option<i32>,
        auto_focus: bool,
    ) -> (u64, bool) {
        let by_pid = pid.and_then(|p| self.pending_restores.remove(&p));
        let restore = by_pid.or_else(|| self.take_pending_app_restore(&spec.app_id));
        let restored = restore.is_some();
        let window_id = self
            .core
            .map_window_with_focus(spec, auto_focus && !restored);
        if let Some(restore) = restore {
            self.core.apply_restored_window_placement(
                window_id,
                TagMask::from_raw(restore.tag_mask),
                restore.slot_index,
                restore.floating,
                restore.focused,
                restore.has_focused_peer,
            );
        }
        (window_id, restored)
    }

    fn take_pending_app_restore(&mut self, app_id: &str) -> Option<PendingRestore> {
        let now = Instant::now();
        self.pending_app_restores.retain(|p| p.expires_at > now);
        let needle = app_id.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        let pos = self
            .pending_app_restores
            .iter()
            .position(|p| p.app_id_lower == needle)?;
        Some(self.pending_app_restores.remove(pos).restore)
    }

    fn sync_toplevel_metadata(&mut self, surface: &ToplevelSurface) {
        let surf_id = surface.wl_surface().id();
        let Some((window_id, already_restored)) = self
            .toplevels
            .get(&surf_id)
            .map(|t| (t.window_id, t.restored))
        else {
            return;
        };
        let (title, app_id) = read_toplevel_metadata(surface);
        let (changed, mut relayout) =
            self.core
                .update_window_metadata(window_id, title, app_id.clone());
        if !already_restored
            && let Some(ref aid) = app_id
            && let Some(restore) = self.take_pending_app_restore(aid)
        {
            if let Some(tracked) = self.toplevels.get_mut(&surf_id) {
                tracked.restored = true;
            }
            self.core.apply_restored_window_placement(
                window_id,
                TagMask::from_raw(restore.tag_mask),
                restore.slot_index,
                restore.floating,
                restore.focused,
                restore.has_focused_peer,
            );
            self.sync_keyboard_focus();
            self.sync_pointer_focus();
            relayout = true;
        }
        if relayout {
            self.push_all_toplevel_configures();
        }
        if changed || relayout {
            self.surface_dirty = true;
        }
    }
}

fn read_toplevel_metadata(surface: &ToplevelSurface) -> (Option<String>, Option<String>) {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|mutex| mutex.lock().ok())
            .map_or((None, None), |role| {
                (role.title.clone(), role.app_id.clone())
            })
    })
}

impl CompositorHandler for HeadlessWaylandState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        // Every surface kind (popups, cursors, subsurfaces, lock surfaces...) drops its
        // captured pixels / held GPU buffer here, so nothing accumulates over a session.
        let id = surface.id();
        // A client that disconnects may lose its wl_surface before its xdg_toplevel; keep
        // the window's last frame either way.
        if let Some(window_id) = self.toplevels.get(&id).map(|t| t.window_id) {
            self.ghost_closing_window(window_id, surface);
        }
        let _ = self.shm_buffers.remove(&id);
        let _ = self.unmapped_toplevels.remove(&id);
        if let Some(committed) = self.dmabuf_buffers.remove(&id)
            && committed.buffer.is_alive()
        {
            committed.buffer.release();
        }
        self.surface_dirty = true;
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every client we insert carries `TrellisClientData` or `XWaylandClientData`, so the
        // fallback is never used; it exists so an unexpected client cannot crash the compositor.
        static FALLBACK: std::sync::LazyLock<CompositorClientState> =
            std::sync::LazyLock::new(CompositorClientState::default);
        if let Some(d) = client.get_data::<TrellisClientData>() {
            return &d.compositor_state;
        }
        if let Some(x) = client.get_data::<XWaylandClientData>() {
            return &x.compositor_state;
        }
        warn!("client without Trellis client data; using fallback compositor state");
        &FALLBACK
    }

    fn commit(&mut self, surface: &WlSurface) {
        let surf_id = surface.id();
        debug!(surface_id = %surf_id, "wl_surface commit");
        // Before the buffers are ingested: a null buffer on a shown toplevel unmaps it, and
        // its last frame must still be there to become the closing snapshot.
        let unmapped_now = self.unmap_toplevel_on_null_buffer(surface);
        self.ingest_surface_tree_buffers(surface);
        self.popups.commit(surface);
        // The commit that unmapped a toplevel is not its next initial commit.
        if !unmapped_now && let Some(toplevel) = self.unmapped_toplevels.remove(&surf_id) {
            self.map_toplevel_on_initial_commit(toplevel);
        }
        self.note_window_commit(surface);

        // Recompute layer-shell configure & exclusive zones if this surface is a tracked layer surface.
        if let Some(ls) = self
            .layer_surfaces
            .iter()
            .find(|ls| ls.wl_surface().id() == surf_id)
            .cloned()
            .filter(|ls| !layer_shell::is_trellis_bar(ls))
        {
            self.configure_free_layer(&ls);
            self.recompute_layer_insets();
            self.focus_new_chat_panel(&ls);
            self.refresh_exclusive_layer_focus();
            self.surface_dirty = true;
        } else if let Some(ls) = self
            .layer_surfaces
            .iter()
            .find(|ls| ls.wl_surface().id() == surf_id)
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
                .any(|ls| ls.wl_surface().id() == surf_id)
        {
            let first_commit = !self.lock_surface_committed;
            self.lock_surface_committed = true;
            if first_commit {
                self.sync_keyboard_focus();
                self.sync_pointer_focus();
            }
        }
    }
}

impl XdgShellHandler for HeadlessWaylandState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Not mapped yet: `app_id`/title usually arrive after `get_toplevel`, and window rules
        // need them. The window joins the layout at its initial commit (see `commit`).
        self.output.enter(surface.wl_surface());
        self.unmapped_toplevels
            .insert(surface.wl_surface().id(), surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.sync_toplevel_metadata(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.sync_toplevel_metadata(&surface);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.purge_surface_tree_buffers(surface.wl_surface());
        self.popups.cleanup();
        self.sync_pointer_focus();
        self.surface_dirty = true;
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(surface.clone())) {
            warn!(error = ?err, "failed tracking xdg_popup");
        }
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
        });
        let _ = surface.send_configure();
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
        });
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let surf_id = surface.wl_surface().id();
        let _ = self.unmapped_toplevels.remove(&surf_id);
        let _ = self.remove_tracked_toplevel(surface.wl_surface());
    }
}

impl XdgDecorationHandler for HeadlessWaylandState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // Enforce Server-Side Decorations (KDE KWin / dwl model).
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.send_configure_if_mapped(&toplevel);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        // Trellis compositor policy always prefers ServerSide borders for tiling consistency.
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.send_configure_if_mapped(&toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.send_configure_if_mapped(&toplevel);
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
        self.output.enter(surface.wl_surface());
        layer_shell::record_layer_namespace(&surface, &namespace);
        debug!(%namespace, "registered wlr-layer-shell surface (awaiting initial commit)");
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        let had_keyboard = self.keyboard.current_focus().as_ref() == Some(surface.wl_surface());
        self.purge_surface_tree_buffers(surface.wl_surface());
        self.layer_surfaces.retain(|s| s != &surface);
        self.recompute_layer_insets();
        if had_keyboard {
            // Give the keyboard back to the focused window (or the next exclusive layer).
            self.sync_keyboard_focus();
        }
        self.surface_dirty = true;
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

impl HeadlessWaylandState {
    /// Returns `true` when the session is unlocked and the currently focused window is a
    /// managed `XWayland` client (used to focus-gate X11 clipboard reads).
    pub(crate) fn is_focused_window_x11(&self) -> bool {
        if self.session_locked {
            return false;
        }
        let Some(focused_id) = self.core.export_wm_state().focused_window_id else {
            return false;
        };
        self.x11_windows
            .values()
            .any(|x| !x.override_redirect && x.window_id == Some(focused_id))
    }

    /// Publishes an X11 `CLIPBOARD` selection to native Wayland clients via `wl_data_device`.
    pub(crate) fn on_x11_new_selection(&mut self, mime_types: Vec<String>) {
        if self.session_locked {
            return;
        }
        if !mime_types.is_empty() {
            self.core.privacy_gate_mut().notify_user_clipboard_copy();
        }
        set_data_device_selection(&self.display_handle, &self.seat, mime_types, ());
    }

    /// Clears the Wayland clipboard only if it is currently owned by the `XWayland` bridge.
    pub(crate) fn on_x11_cleared_selection(&self) {
        if current_data_device_selection_userdata(&self.seat).is_some() {
            clear_data_device_selection(&self.display_handle, &self.seat);
        }
    }

    /// Streams the active native Wayland client's clipboard into an X11 requester's `fd`.
    pub(crate) fn on_x11_send_selection(&self, mime_type: String, fd: OwnedFd) {
        if !self.is_focused_window_x11() {
            return;
        }
        if let Err(err) = request_data_device_client_selection(&self.seat, mime_type, fd) {
            debug!(error = %err, "failed forwarding Wayland clipboard data to X11");
        }
    }

    /// Drops any pending Wayland→X11 transfer FDs and clears any X11-owned Wayland clipboard.
    pub(crate) fn on_x11_disconnected_selection(&mut self) {
        self.pending_x11_selection_sends.clear();
        self.on_x11_cleared_selection();
    }
}

impl SelectionHandler for HeadlessWaylandState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        // Only a real new copy (a source with content) lifts the post-blackout mask; clearing
        // the clipboard (`source == None`) must not.
        if ty == SelectionTarget::Clipboard && source.is_some() {
            self.core.privacy_gate_mut().notify_user_clipboard_copy();
        }
        if ty == SelectionTarget::Clipboard
            && !self.session_locked
            && self.x11_display.is_some()
            && let Some(ref mut xwm) = self.xwm
        {
            let mimes = source.map(|s| s.mime_types());
            if let Err(err) = xwm.new_selection(ty, mimes) {
                debug!(error = %err, "failed forwarding Wayland clipboard to X11Wm");
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &Self::SelectionUserData,
    ) {
        const MAX_PENDING_X11_SENDS: usize = 64;
        if ty != SelectionTarget::Clipboard
            || self.session_locked
            || self.x11_display.is_none()
            || self.xwm.is_none()
        {
            return;
        }
        if self.pending_x11_selection_sends.len() < MAX_PENDING_X11_SENDS {
            self.pending_x11_selection_sends.push((ty, mime_type, fd));
        } else {
            warn!("dropping Wayland->X11 clipboard request: pending queue full");
        }
    }
}

impl ClientDndGrabHandler for HeadlessWaylandState {}
impl ServerDndGrabHandler for HeadlessWaylandState {}

impl DataDeviceHandler for HeadlessWaylandState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl SessionLockHandler for HeadlessWaylandState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if self.session_locked && self.active_session_lock_is_live() {
            // A second locker must never be confirmed while a live lock exists; dropping the
            // `SessionLocker` sends `finished` to it.
            warn!("rejecting ext-session-lock-v1 lock request: session is already locked");
            drop(confirmation);
            return;
        }
        // Engage compositor-authoritative screen-lock Privacy Blackout BEFORE confirming lock.
        let _ = self.core.privacy_gate_mut().set_screen_locked(true);
        self.session_locked = true;
        self.lock_surface_committed = false;
        // Fail closed: no saved frame or closed window's snapshot outlives the lock.
        self.finish_layout_transaction();
        let object = confirmation.ext_session_lock().clone();
        // Surfaces from a previous (dead) locker must never be shown or focused again.
        for stale in std::mem::take(&mut self.lock_surfaces) {
            self.purge_surface_tree_buffers(stale.wl_surface());
        }
        self.confirmed_lock = Some(ConfirmedSessionLock {
            client: object.client().map(|c| c.id()),
            object,
            unlock_requested: false,
        });
        confirmation.lock();
        // Release any held keys (e.g. Super+Shift from Super+Shift+L) and pull keyboard, pointer,
        // and clipboard focus off the desktop immediately before the lock surface maps.
        self.release_all_pressed_keys();
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
        self.surface_dirty = true;
        info!("ext-session-lock-v1 engaged (Privacy Blackout active)");
    }

    fn unlock(&mut self) {
        // Smithay forwards `unlock_and_destroy` from ANY lock object here (even ones we
        // refused), and the confirmed object is still alive while its own destructor is being
        // dispatched. So only note the request; `resolve_pending_unlock` decides after dispatch.
        if let Some(confirmed) = self.confirmed_lock.as_mut() {
            confirmed.unlock_requested = true;
        }
    }

    fn new_surface(&mut self, surface: LockSurface, _output: WlOutput) {
        // Smithay hands us lock surfaces from ANY ext_session_lock_v1 object, including ones
        // we refused. Only the confirmed locker's live lock may put a surface on screen;
        // otherwise a refused client could show a fake lock screen and receive the password.
        let owner_ok = self.session_locked
            && self.confirmed_lock.as_ref().is_some_and(|confirmed| {
                confirmed.object.is_alive()
                    && surface.wl_surface().client().map(|c| c.id()) == confirmed.client
            });
        if !owner_ok {
            warn!("ignoring ext-session-lock-v1 surface from a client that does not own the lock");
            return;
        }
        self.output.enter(surface.wl_surface());
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((self.output_size.0, self.output_size.1)));
        });
        surface.send_configure();
        self.lock_surfaces.push(surface);
        self.sync_keyboard_focus();
        self.sync_pointer_focus();
    }
}

delegate_compositor!(HeadlessWaylandState);
delegate_shm!(HeadlessWaylandState);
delegate_dmabuf!(HeadlessWaylandState);
delegate_viewporter!(HeadlessWaylandState);
delegate_data_device!(HeadlessWaylandState);
delegate_seat!(HeadlessWaylandState);
delegate_output!(HeadlessWaylandState);
delegate_xdg_shell!(HeadlessWaylandState);
delegate_xdg_decoration!(HeadlessWaylandState);
delegate_layer_shell!(HeadlessWaylandState);
delegate_session_lock!(HeadlessWaylandState);
delegate_xwayland_shell!(HeadlessWaylandState);

impl GlobalDispatch<ExtIdleNotifierV1, ()> for HeadlessWaylandState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtIdleNotifierV1>,
        (): &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ExtIdleNotifierV1,
        request: ext_idle_notifier_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_idle_notifier_v1::Request::GetIdleNotification { id, timeout, .. } => {
                let resource = data_init.init(id, ());
                state
                    .idle_tracker
                    .notifications
                    .push(IdleNotificationEntry {
                        resource,
                        timeout: Duration::from_millis(u64::from(timeout)),
                        since: Instant::now(),
                        is_idle: false,
                        ignore_inhibit: false,
                    });
            }
            ext_idle_notifier_v1::Request::GetInputIdleNotification { id, timeout, .. } => {
                let resource = data_init.init(id, ());
                state
                    .idle_tracker
                    .notifications
                    .push(IdleNotificationEntry {
                        resource,
                        timeout: Duration::from_millis(u64::from(timeout)),
                        since: Instant::now(),
                        is_idle: false,
                        ignore_inhibit: true,
                    });
            }
            ext_idle_notifier_v1::Request::Destroy | _ => {}
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtIdleNotificationV1,
        request: ext_idle_notification_v1::Request,
        (): &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, ext_idle_notification_v1::Request::Destroy) {
            let target = resource.id();
            state
                .idle_tracker
                .notifications
                .retain(|entry| entry.resource.id() != target && entry.resource.is_alive());
        }
    }
}

fn create_headless_output(
    dh: &DisplayHandle,
    phys_width: u32,
    phys_height: u32,
    scale: u32,
) -> Output {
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
            i32::try_from(phys_width).unwrap_or(1920),
            i32::try_from(phys_height).unwrap_or(1080),
        )
            .into(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(OutputScale::Integer(i32::try_from(scale).unwrap_or(1))),
        Some(Point::from((0, 0))),
    );
    output.set_preferred(mode);
    let _global = output.create_global::<HeadlessWaylandState>(dh);
    output
}

#[derive(Debug)]
struct IdleTracker {
    notifications: Vec<IdleNotificationEntry>,
    last_input_activity: Instant,
    inhibited: bool,
    /// When idle inhibition last ended; automatic idle time counts from here at the earliest.
    inhibit_ended: Instant,
    lock_triggered: bool,
}

impl IdleTracker {
    fn new() -> Self {
        Self {
            notifications: Vec::new(),
            last_input_activity: Instant::now(),
            inhibited: false,
            inhibit_ended: Instant::now(),
            lock_triggered: false,
        }
    }
}

#[derive(Debug)]
struct IdleNotificationEntry {
    resource: ExtIdleNotificationV1,
    timeout: Duration,
    since: Instant,
    is_idle: bool,
    ignore_inhibit: bool,
}

/// Builds the tiling core with its single logical output.
fn new_headless_core(
    config: TrellisConfig,
    logical_width: u32,
    logical_height: u32,
) -> Result<CompositorCore, HeadlessError> {
    let mut core = CompositorCore::new(config)?;
    core.connect_output(
        DEFAULT_HEADLESS_OUTPUT,
        Rect {
            x: 0,
            y: 0,
            width: logical_width,
            height: logical_height,
        },
    );
    Ok(core)
}

/// The `ext_session_lock_v1` lock we confirmed with `locked`.
///
/// Smithay forwards `unlock_and_destroy` from *any* lock object (even ones we refused) to
/// [`SessionLockHandler::unlock`], and the confirmed object is still alive while its own
/// destructor is dispatched, so `unlock` only sets `unlock_requested` and
/// [`HeadlessWaylandState::resolve_pending_unlock`] authenticates it after dispatch.
#[derive(Debug)]
struct ConfirmedSessionLock {
    object: ExtSessionLockV1,
    /// Owning client, to tell a real `unlock_and_destroy` from the lock client crashing.
    client: Option<ClientId>,
    unlock_requested: bool,
}

/// Redraw reasons that only need the GPU passes (cached base texture reused).
#[derive(Debug, Clone, Copy, Default)]
struct RedrawHints {
    /// A GPU (`dmabuf`) surface committed a new frame.
    gpu: bool,
    /// The pointer moved.
    cursor: bool,
}

/// Who owns the Wayland socket file a server listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketOwnership {
    /// We bound it; remove the file when the server drops.
    Owned,
    /// Inherited from `trellis-comp --session`; the wrapper removes it at session end.
    Inherited,
}

/// Who renders screen captures for a [`HeadlessWaylandServer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureRendering {
    /// [`HeadlessWaylandServer::pump_once`] renders them from cached `wl_shm` buffers. Windows
    /// showing `dmabuf` content then fail to capture (headless tests, `--nested`).
    Cpu,
    /// The backend takes them with [`HeadlessWaylandState::take_pending_captures`] and
    /// renders them on the GPU (`--drm`).
    Backend,
}

/// Longest a GUI relaunch waits for its pre-reload instance to exit.
const RELAUNCH_MAX_WAIT: Duration = Duration::from_secs(8);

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
    spawned_children: Vec<Child>,
    xwayland_spawned: bool,
    /// When `true`, terminals run inside `shpool` sessions that survive reloads. Only live
    /// backends enable this; tests never create sessions on the host (Rule #7).
    terminal_persistence: bool,
    /// Terminal process ID -> its `shpool` session, so closing the window ends the session and
    /// a reload can reattach it.
    terminal_sessions: HashMap<u32, String>,
    /// Session terminals that have mapped a window. Only these end their session when they
    /// exit; a terminal that never came up (e.g. a failed reattach) leaves the shell alive.
    terminal_mapped: std::collections::HashSet<u32>,
    /// GUI relaunches waiting for their pre-reload instance to exit.
    deferred_launches: Vec<DeferredLaunch>,
    /// In-flight `shpool kill` processes (reaped in `pump_once`, awaited before a reload).
    session_kills: Vec<Child>,
    /// Set once a reload checkpoint has been saved: nothing new may be spawned after that, or
    /// it would exist twice (once from the checkpoint, once live on the persistent socket).
    spawns_frozen: bool,
    /// Relaunched GUI apps by new PID, kept until the process exits so a reload that happens
    /// before their window appears still checkpoints them.
    relaunched_apps: HashMap<u32, SavedGuiApp>,
    /// Whether the socket file is ours to delete on drop (not when inherited from
    /// `trellis-comp --session`, whose socket must outlive this compositor instance).
    socket_ownership: SocketOwnership,
    /// Trusted capture socket, once [`Self::enable_capture_socket`] bound it.
    capture_listener: Option<(UnixListener, PathBuf)>,
    /// Who renders screen captures.
    capture_rendering: CaptureRendering,
    /// Program run for the `Super+N` quick-note popup (`trellis-shell` on `PATH` by default;
    /// tests point it at the freshly built binary).
    note_popup_program: PathBuf,
    /// Program run for the `Super+Space` chat panel, and the link to the running one.
    chat_panel_program: PathBuf,
    chat_panel: chat_panel::ChatPanelLink,
}

/// A saved GUI app whose relaunch waits for the old instance (`old_pid`) to exit, or until
/// `deadline`, so single-instance apps (Firefox, Chromium) don't hand off to a dying process.
struct DeferredLaunch {
    saved: SavedGuiApp,
    old_pid: Option<i32>,
    restore: PendingRestore,
    spawn: bool,
    deadline: Instant,
}

impl HeadlessWaylandServer {
    /// Starts a new isolated Wayland display server listening at `runtime_dir/socket_name`
    /// with integer output scale `1`.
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
        Self::bind_in_dir_scaled(
            runtime_dir,
            socket_name,
            config,
            output_width,
            output_height,
            1,
        )
    }

    /// Starts a new isolated Wayland display server listening at `runtime_dir/socket_name`
    /// with physical pixel dimensions `(phys_width, phys_height)` and integer `HiDPI`
    /// `output_scale` (`1..=4`).
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if socket setup fails or [`HeadlessError::Proto`] if
    /// `config` contains invalid rules.
    pub fn bind_in_dir_scaled(
        runtime_dir: &Path,
        socket_name: &str,
        config: TrellisConfig,
        phys_width: u32,
        phys_height: u32,
        output_scale: u32,
    ) -> Result<Self, HeadlessError> {
        std::fs::create_dir_all(runtime_dir)?;
        let socket_path = runtime_dir.join(socket_name);
        if socket_path.exists() {
            std::fs::remove_file(&socket_path)?;
        }
        let listener = UnixListener::bind(&socket_path)?;
        let mut server = Self::from_listener(
            runtime_dir,
            socket_name,
            listener,
            config,
            phys_width,
            phys_height,
            output_scale,
        )?;
        server.socket_ownership = SocketOwnership::Owned;
        Ok(server)
    }

    /// Like [`Self::bind_in_dir_scaled`] but serves an already-bound `listener` (inherited from
    /// `trellis-comp --session`). The socket file at `runtime_dir/socket_name` belongs to the
    /// wrapper and is **not** removed when this server drops, so it survives reloads.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if the listener cannot be made non-blocking or
    /// [`HeadlessError::Proto`] if `config` contains invalid rules.
    pub fn from_listener(
        runtime_dir: &Path,
        socket_name: &str,
        listener: UnixListener,
        config: TrellisConfig,
        phys_width: u32,
        phys_height: u32,
        output_scale: u32,
    ) -> Result<Self, HeadlessError> {
        let socket_path = runtime_dir.join(socket_name);
        listener.set_nonblocking(true)?;

        let display: Display<HeadlessWaylandState> =
            Display::new().map_err(|err| HeadlessError::WaylandInit(err.to_string()))?;
        let dh = display.handle();
        let state = HeadlessWaylandState::new(&dh, config, phys_width, phys_height, output_scale)?;
        let (logical_w, logical_h) = state.output_size();

        info!(
            socket = %socket_path.display(),
            phys_width,
            phys_height,
            logical_w,
            logical_h,
            output_scale = state.output_scale(),
            "started isolated headless Smithay Wayland server"
        );

        Ok(Self {
            display,
            state,
            listener,
            socket_name: socket_name.to_owned(),
            socket_path,
            spawned_children: Vec::new(),
            xwayland_spawned: false,
            terminal_persistence: false,
            terminal_sessions: HashMap::new(),
            terminal_mapped: std::collections::HashSet::new(),
            deferred_launches: Vec::new(),
            session_kills: Vec::new(),
            spawns_frozen: false,
            relaunched_apps: HashMap::new(),
            socket_ownership: SocketOwnership::Inherited,
            capture_listener: None,
            capture_rendering: CaptureRendering::Cpu,
            note_popup_program: PathBuf::from("trellis-shell"),
            chat_panel_program: PathBuf::from("trellis-shell"),
            chat_panel: chat_panel::ChatPanelLink::default(),
        })
    }

    /// Spawns a rootless `XWayland` server and attaches Smithay's `X11Wm` so legacy X11 GUI
    /// applications (e.g. VLC 3.0 Qt5) run seamlessly alongside native Wayland clients.
    ///
    /// The returned [`XWaylandRuntime`] owns the `!Send` `calloop` loop that drives `Xwayland`;
    /// the caller must keep it alive and call [`Self::pump_xwayland`] after every
    /// [`Self::pump_once`]. Dropping it shuts X11 support down.
    ///
    /// Set `export_display_to_systemd` only for the real login session (`--drm`): it pushes
    /// `DISPLAY` into `systemd --user`, which would clobber the host session if done from a
    /// nested compositor or a test.
    ///
    /// Returns `None` (after logging a warning) if `XWayland` was already enabled on this
    /// server or `/usr/bin/Xwayland` cannot be spawned; the compositor then continues in pure
    /// Wayland mode.
    pub fn enable_xwayland(&mut self, export_display_to_systemd: bool) -> Option<XWaylandRuntime> {
        if self.xwayland_spawned {
            warn!("enable_xwayland called twice; ignoring the second call");
            return None;
        }
        let dh = self.display.handle();
        match spawn_xwayland_runtime(&dh, export_display_to_systemd) {
            Ok(runtime) => {
                self.xwayland_spawned = true;
                Some(runtime)
            }
            Err(err) => {
                warn!(error = %err, "XWayland unavailable; continuing in pure Wayland mode");
                None
            }
        }
    }

    /// Dispatches pending `XWayland` / `X11Wm` events against this server's state and flushes
    /// any resulting Wayland events to clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing Wayland clients fails.
    pub fn pump_xwayland(&mut self, runtime: &mut XWaylandRuntime) -> Result<(), HeadlessError> {
        runtime.dispatch(&mut self.state);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Convenience for live backends: [`Self::enable_xwayland`] followed by
    /// [`Self::wait_xwayland_ready`] for up to `timeout`.
    pub fn start_xwayland(
        &mut self,
        export_display_to_systemd: bool,
        timeout: Duration,
    ) -> Option<XWaylandRuntime> {
        let mut runtime = self.enable_xwayland(export_display_to_systemd)?;
        let _ = self.wait_xwayland_ready(&mut runtime, timeout);
        Some(runtime)
    }

    /// Pumps Wayland and `XWayland` briefly (up to `timeout`) until `XWayland` reports its
    /// ready `DISPLAY` name (e.g. `":0"`), returning `Some(display)` if ready in time.
    pub fn wait_xwayland_ready(
        &mut self,
        runtime: &mut XWaylandRuntime,
        timeout: Duration,
    ) -> Option<String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(ref disp) = self.state.x11_display {
                return Some(disp.clone());
            }
            if let Err(err) = self.pump_once().and_then(|()| self.pump_xwayland(runtime)) {
                warn!(error = %err, "pump failed while waiting for XWayland");
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.state.x11_display.clone()
    }

    /// Returns the active `XWayland` `DISPLAY` string (for example `":0"`), if ready.
    #[must_use]
    pub fn x11_display(&self) -> Option<&str> {
        self.state.x11_display.as_deref()
    }

    /// Advertises `zwp_linux_dmabuf_v1` to Wayland clients so GPU-accelerated apps (browsers,
    /// Electron, Vulkan/OpenGL apps, `Alacritty`/`Kitty`, `wgpu`) can submit zero-copy DMA-BUFs.
    ///
    /// When `main_device` is provided (the GPU render node `dev_t`), advertises v4
    /// `DmabufFeedback` with the GPU's format/modifier tranches; otherwise advertises v3
    /// format modifiers directly.
    pub fn enable_dmabuf(&mut self, main_device: Option<u64>, formats: &[DrmFormat]) {
        if formats.is_empty() || self.state.dmabuf_global.is_some() {
            return;
        }
        let dh = self.display.handle();
        let feedback = main_device.and_then(|dev| {
            DmabufFeedbackBuilder::new(dev, formats.iter().copied())
                .build()
                .ok()
        });
        let global = if let Some(feedback) = feedback {
            info!(
                format_count = formats.len(),
                "advertising zwp_linux_dmabuf_v1 (v4 default feedback)"
            );
            self.state
                .dmabuf_state
                .create_global_with_default_feedback::<HeadlessWaylandState>(&dh, &feedback)
        } else {
            info!(
                format_count = formats.len(),
                "advertising zwp_linux_dmabuf_v1 (v3)"
            );
            self.state
                .dmabuf_state
                .create_global::<HeadlessWaylandState>(&dh, formats.iter().copied())
        };
        self.state.dmabuf_global = Some(global);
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

    /// Sets how long a layout transaction waits for clients before showing the new layout
    /// (default [`crate::transaction::LAYOUT_TRANSACTION_TIMEOUT`]). Applies to transactions
    /// started afterwards. Tests use a long timeout to hold a transaction open on purpose.
    pub const fn set_layout_transaction_timeout(&mut self, timeout: Duration) {
        self.state.layout_txn.set_timeout(timeout);
    }

    /// Exports the current [`WmState`] snapshot, with each window's client process id.
    #[must_use]
    pub fn wm_state(&self) -> WmState {
        let mut wm = self.state.core.export_wm_state();
        for window in &mut wm.windows {
            window.pid = self
                .client_pid_for_window(window.id)
                .and_then(|pid| u32::try_from(pid).ok())
                .filter(|pid| *pid > 0);
        }
        wm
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
        self.state.notify_input_activity();
        if self.state.session_locked {
            // While locked no compositor keybind may run (no reload, logout, close, privacy
            // toggle, launcher…); keys fall through to the lock surface instead.
            return Ok(None);
        }
        let Some(action) = resolve_keybind(mods, key) else {
            return Ok(None);
        };
        let moves_focus = action.moves_focus();
        let outcome = self.state.core.execute_action(action);
        match outcome {
            ActionOutcome::RelayoutRequired => {
                if moves_focus && self.state.core.focused_window_id().is_some() {
                    self.state.release_on_demand_layer();
                }
                self.state.after_core_change();
            }
            ActionOutcome::CloseWindowRequested(target_id) => {
                let _ = self.request_close(target_id);
            }
            ActionOutcome::SpawnTerminalRequested => {
                // Its window takes the keyboard from the chat panel, which stays open.
                self.spawn_terminal();
            }
            ActionOutcome::SpawnLauncherRequested => {
                self.spawn_launcher();
            }
            ActionOutcome::NotePopupRequested(ref target) => {
                self.hide_chat_panel();
                self.spawn_note_popup(target.as_ref());
            }
            ActionOutcome::PrivacyChanged(ref privacy) if privacy.active => {
                // A note typed into an open popup would reach the AI after blackout began.
                self.close_note_popups();
            }
            ActionOutcome::SpawnDrawerRequested => {
                self.hide_chat_panel();
                self.spawn_drawer();
            }
            ActionOutcome::LockSessionRequested => {
                self.spawn_screen_locker();
            }
            ActionOutcome::StayAwakeRequested(cmd) => {
                self.state.apply_stay_awake(cmd);
                self.state.surface_dirty = true;
            }
            ActionOutcome::ShellSignal("toggle_ai_console") => self.toggle_chat_panel(),
            ActionOutcome::ShellSignal("safe_mode") => {
                self.spawn_safe_shell();
            }
            ActionOutcome::PrivacyChanged(_)
            | ActionOutcome::ShellSignal(_)
            | ActionOutcome::ExitRequested
            | ActionOutcome::ReloadRequested
            | ActionOutcome::NoOp => {}
        }
        self.display.flush_clients()?;
        Ok(Some(outcome))
    }

    /// Politely asks window `id` to close (`xdg_toplevel::close`, or `WM_DELETE_WINDOW` for
    /// X11 windows that support it). Returns `false` if it has no such window.
    #[must_use]
    pub fn request_close(&self, id: u64) -> bool {
        let state = &self.state;
        if let Some(tracked) = state.toplevels.values().find(|t| t.window_id == id) {
            tracked.surface.send_close();
            return true;
        }
        state
            .x11_windows
            .values()
            .find(|x| x.window_id == Some(id))
            .is_some_and(|x11| x11.surface.close().is_ok())
    }

    /// Sends a polite `close` event to saved non-reconnecting GUI apps (such as Firefox and
    /// Brave) and pumps Wayland briefly (up to `timeout`) so they flush session state cleanly
    /// before compositor reload instead of showing a crash-recovery dialog.
    ///
    /// Apps that block on a confirmation dialog fall back cleanly once `timeout` expires.
    pub fn gracefully_close_relaunch_apps(&mut self, ckpt: &ReloadCheckpoint, timeout: Duration) {
        let saved_app_ids: Vec<&str> = ckpt
            .apps
            .iter()
            .filter(|a| crate::persistence::should_gracefully_close_on_reload(&a.app_id))
            .map(|a| a.app_id.as_str())
            .collect();
        if saved_app_ids.is_empty() {
            return;
        }

        let wm = self.state.core.export_wm_state();
        let matches_saved = |wid| -> bool {
            wm.windows
                .iter()
                .find(|w| w.id == wid)
                .is_some_and(|w| saved_app_ids.contains(&w.app_id.as_str()))
        };

        let mut target_pids: Vec<i32> = Vec::new();
        let mut sent_any = false;
        for tracked in self.state.toplevels.values() {
            if !matches_saved(tracked.window_id) {
                continue;
            }
            tracked.surface.send_close();
            sent_any = true;
            if let Some(pid) = self.client_pid_for_window(tracked.window_id)
                && pid > 0
                && !target_pids.contains(&pid)
            {
                target_pids.push(pid);
            }
        }
        for x11 in self.state.x11_windows.values() {
            if let Some(wid) = x11.window_id
                && matches_saved(wid)
            {
                let _ = x11.surface.close();
                sent_any = true;
                if let Some(pid) = self.client_pid_for_window(wid)
                    && pid > 0
                    && !target_pids.contains(&pid)
                {
                    target_pids.push(pid);
                }
            }
        }
        if !sent_any {
            return;
        }
        let _ = self.display.flush_clients();

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if target_pids
                .iter()
                .all(|&pid| !crate::persistence::process_alive(pid))
            {
                info!(
                    count = target_pids.len(),
                    "all graceful-close GUI apps exited cleanly before reload"
                );
                return;
            }
            let _ = self.pump_once();
            std::thread::sleep(Duration::from_millis(20));
        }
        let remaining = target_pids
            .iter()
            .filter(|&&pid| crate::persistence::process_alive(pid))
            .count();
        info!(
            remaining,
            "graceful-close wait timed out; proceeding with reload"
        );
    }

    /// Captures a bounded [`ReloadCheckpoint`] of the active output view, fail-closed privacy
    /// state, and open terminal working directories prior to an in-session binary reload.
    #[must_use]
    pub fn build_reload_checkpoint(&self) -> ReloadCheckpoint {
        let wm = self.state.core.export_wm_state();
        let (selected_tags, layout, mfact, nmaster) = self.state.core.primary_output_view();
        let privacy = self.state.core.privacy_gate().state();
        let user_blackout =
            privacy.active && privacy.trigger == Some(trellis_proto::PrivacyTrigger::UserHotkey);

        let mut terminals = Vec::new();
        let mut apps = Vec::new();
        // A multi-window terminal process (kitty, alacritty) owns ONE session: only its first
        // window carries it, or two restored terminals would `attach -f` and fight over it.
        let mut sessions_saved: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Iterate `wm.windows` in deterministic tiling order (never `HashMap` `toplevels.values()`!)
        // so reloaded terminals and GUI apps keep their exact master/stack positions, tags, and focus.
        for (slot_index, summary) in wm.windows.iter().enumerate() {
            let app_lower = summary.app_id.to_ascii_lowercase();
            if matches!(
                app_lower.as_str(),
                "trellis-launcher" | "trellis-drawer" | "trellis-shell" | NOTE_POPUP_APP_ID
            ) {
                continue;
            }
            let Some(pid) = self.client_pid_for_window(summary.id) else {
                continue;
            };
            let focused = wm.focused_window_id == Some(summary.id);
            // A Trellis shpool session identifies a terminal regardless of its app_id.
            let owns_session =
                u32::try_from(pid).is_ok_and(|p| self.terminal_sessions.contains_key(&p));
            let is_terminal = owns_session
                || matches!(
                    app_lower.as_str(),
                    "foot" | "footclient" | "kitty" | "alacritty" | "wezterm" | "org.kde.konsole"
                );
            if is_terminal {
                let session = u32::try_from(pid)
                    .ok()
                    .and_then(|p| self.terminal_sessions.get(&p).cloned())
                    .filter(|name| sessions_saved.insert(name.clone()));
                let cwd = resolve_client_cwd(pid);
                if session.is_some() || cwd.is_some() {
                    terminals.push(SavedTerminal {
                        cwd: cwd.unwrap_or_else(|| PathBuf::from("/")),
                        tag_mask: summary.tag_mask,
                        focused,
                        slot_index,
                        session,
                    });
                }
            } else if !crate::autostart::unit::pid_in_trellis_app_scope(pid)
                // Autostarted apps (polkit agent, XDG autostart) are skipped: `trellis-comp
                // --session` restarts them itself, so checkpointing them would start them twice.
                && let Some(argv) = resolve_client_cmdline(pid)
            {
                apps.push(SavedGuiApp {
                    app_id: summary.app_id.clone(),
                    argv,
                    cwd: resolve_direct_cwd(pid),
                    slot_index,
                    tag_mask: summary.tag_mask,
                    floating: summary.floating,
                    focused,
                    pid: Some(pid),
                });
            }
        }

        self.append_unmapped_restores(&mut terminals, &mut apps);
        let per_tag_layouts = self.state.core.primary_output_per_tag_layouts();
        ReloadCheckpoint::new(
            selected_tags,
            layout,
            mfact,
            nmaster,
            user_blackout,
            privacy.clipboard_masked,
            terminals,
            apps,
            per_tag_layouts,
        )
    }

    /// Adds work that has no window yet, so a quick second reload never loses it:
    /// shpool terminals still starting, GUI relaunches still waiting for their old instance,
    /// and relaunched apps whose window has not appeared yet.
    fn append_unmapped_restores(
        &self,
        terminals: &mut Vec<SavedTerminal>,
        apps: &mut Vec<SavedGuiApp>,
    ) {
        // Every PID that owns a managed window, X11 (`_NET_WM_PID`) included: anything here was
        // already saved by the window loop and must not be saved twice (it would relaunch twice).
        let mapped: std::collections::HashSet<i32> = self
            .state
            .core
            .export_wm_state()
            .windows
            .iter()
            .filter_map(|w| self.client_pid_for_window(w.id))
            .chain(self.live_toplevel_client_pids())
            .collect();
        let is_unmapped = |pid: u32| i32::try_from(pid).is_ok_and(|p| !mapped.contains(&p));
        let mut next_slot = terminals.len().saturating_add(apps.len());
        for (&pid, session) in &self.terminal_sessions {
            // A terminal that already mapped and now has no window is closing, not starting:
            // saving it would bring back a shell the user just closed.
            if !is_unmapped(pid) || self.terminal_mapped.contains(&pid) {
                continue;
            }
            let restore = i32::try_from(pid)
                .ok()
                .and_then(|p| self.state.pending_restores.get(&p).copied());
            terminals.push(SavedTerminal {
                cwd: PathBuf::from("/"),
                tag_mask: restore.map_or(1, |r| r.tag_mask),
                focused: restore.is_some_and(|r| r.focused),
                slot_index: restore.map_or(next_slot, |r| r.slot_index),
                session: Some(session.clone()),
            });
            next_slot = next_slot.saturating_add(1);
        }
        for launch in self
            .deferred_launches
            .iter()
            .filter(|d| d.spawn && !d.old_pid.is_some_and(|pid| mapped.contains(&pid)))
        {
            let mut saved = launch.saved.clone();
            saved.pid = launch.old_pid;
            apps.push(saved);
        }
        for (&pid, saved) in &self.relaunched_apps {
            if is_unmapped(pid) && i32::try_from(pid).is_ok_and(crate::persistence::process_alive) {
                let mut saved = saved.clone();
                saved.pid = i32::try_from(pid).ok();
                apps.push(saved);
            }
        }
    }

    /// Resolves the owning process ID of a managed window for reload checkpointing.
    ///
    /// Wayland toplevels use the client socket's `SO_PEERCRED` PID. `XWayland` windows cannot
    /// (their Wayland client is `Xwayland` itself, which must never be relaunched), so they use
    /// the X11 `_NET_WM_PID` property instead; windows without it are skipped.
    fn client_pid_for_window(&self, window_id: u64) -> Option<i32> {
        if let Some(tracked) = self
            .state
            .toplevels
            .values()
            .find(|t| t.window_id == window_id)
        {
            let client = self
                .state
                .display_handle
                .get_client(tracked.surface.wl_surface().id())
                .ok()?;
            return client
                .get_credentials(&self.state.display_handle)
                .ok()
                .map(|creds| creds.pid);
        }
        self.state
            .x11_windows
            .values()
            .find(|x| x.window_id == Some(window_id))
            .and_then(|x| x.surface.pid())
            .and_then(|pid| i32::try_from(pid).ok())
    }

    /// Applies a [`ReloadCheckpoint`] captured moments before an in-session compositor reload:
    /// restores tag/layout state, re-engages Privacy Blackout fail-closed if it was active,
    /// and re-launches saved terminals and GUI apps in their exact pre-reload slots and tags.
    pub fn apply_reload_checkpoint(&mut self, ckpt: &ReloadCheckpoint) {
        let gate = self.state.core.privacy_gate_mut();
        if ckpt.user_privacy_blackout {
            if !gate.is_active() {
                let _ = gate.toggle_user_hotkey();
            }
        } else if ckpt.clipboard_masked && !gate.state().clipboard_masked {
            // Preserve post-blackout clipboard mask across reload by toggling cleanly.
            let _ = gate.toggle_user_hotkey();
            let _ = gate.toggle_user_hotkey();
        }

        self.state.core.restore_output_view(
            TagMask::from_raw(ckpt.selected_tags),
            ckpt.layout,
            ckpt.mfact,
            ckpt.nmaster,
            &ckpt.per_tag_layouts,
        );
        self.state.surface_dirty = true;
        self.state.pending_restores.clear();
        self.state.pending_app_restores.clear();
        let has_focused_peer =
            ckpt.terminals.iter().any(|t| t.focused) || ckpt.apps.iter().any(|a| a.focused);

        if ckpt.terminals.is_empty() && ckpt.apps.is_empty() {
            let _ = self.spawn_terminal_in_dir(None);
            return;
        }

        for saved in &ckpt.terminals {
            let dir = saved.cwd.is_dir().then_some(saved.cwd.as_path());
            let session = saved
                .session
                .as_deref()
                .filter(|name| crate::persistence::is_trellis_session_name(name));
            if let Some(pid) = self.spawn_terminal_session(dir, session)
                && let Ok(pid_i32) = i32::try_from(pid)
            {
                self.state.pending_restores.insert(
                    pid_i32,
                    PendingRestore {
                        slot_index: saved.slot_index,
                        tag_mask: saved.tag_mask,
                        floating: false,
                        focused: saved.focused,
                        has_focused_peer,
                    },
                );
            }
        }

        let mut spawned_single_instance: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Long enough to cover waiting for old instances to exit plus a slow cold start.
        let app_expires = Instant::now() + Duration::from_secs(30);
        let launch_deadline = Instant::now() + RELAUNCH_MAX_WAIT;
        for saved in &ckpt.apps {
            let restore = PendingRestore {
                slot_index: saved.slot_index,
                tag_mask: saved.tag_mask,
                floating: saved.floating,
                focused: saved.focused,
                has_focused_peer,
            };
            let app_key = saved.app_id.trim().to_ascii_lowercase();
            let is_single_instance = matches!(
                app_key.as_str(),
                "firefox" | "firefox-esr" | "brave-browser" | "chromium" | "google-chrome"
            );
            let should_spawn =
                !is_single_instance || spawned_single_instance.insert(app_key.clone());
            let mut relaunch = saved.clone();
            relaunch.argv = crate::persistence::normalize_relaunch_argv(relaunch.argv);
            if let Some(old_pid) = saved.pid {
                // If the old instance reconnects instead of dying, put it back in its slot.
                self.state.pending_restores.insert(old_pid, restore);
            }
            self.deferred_launches.push(DeferredLaunch {
                saved: relaunch,
                old_pid: saved.pid,
                restore,
                spawn: should_spawn,
                deadline: launch_deadline,
            });
            if !app_key.is_empty() {
                self.state.pending_app_restores.push(PendingAppRestore {
                    app_id_lower: app_key,
                    restore,
                    expires_at: app_expires,
                });
            }
        }
    }

    /// Number of GUI relaunches still waiting for their pre-reload instance to exit.
    #[must_use]
    pub const fn pending_relaunch_count(&self) -> usize {
        self.deferred_launches.len()
    }

    /// Enables `shpool`-backed terminals that survive `trellis-reload` (live backends only).
    /// Has no effect unless `shpool` is installed.
    pub fn set_terminal_persistence(&mut self, enabled: bool) {
        self.terminal_persistence = enabled && crate::persistence::shpool_available();
        if enabled && !self.terminal_persistence {
            info!("shpool not installed; terminals will not survive reloads");
        }
    }

    /// Reattaches live Trellis `shpool` sessions that no terminal is showing: sessions left
    /// over from a compositor crash, or dropped from an oversized checkpoint. Instead of
    /// running invisibly forever (or being killed), they come back as terminals.
    pub fn adopt_orphan_terminal_sessions(&mut self) {
        if !self.terminal_persistence {
            return;
        }
        let tracked: std::collections::HashSet<String> =
            self.terminal_sessions.values().cloned().collect();
        for name in crate::persistence::list_trellis_sessions() {
            if !tracked.contains(&name) {
                info!(session = %name, "reattaching orphaned shpool session");
                let _ = self.spawn_terminal_session(None, Some(&name));
            }
        }
    }

    /// Ends every Trellis `shpool` session (tracked or orphaned); used on logout so shells
    /// don't keep running invisibly after the session ends.
    pub fn end_all_terminal_sessions(&mut self) {
        let mut sessions: Vec<String> = self.terminal_sessions.drain().map(|(_, s)| s).collect();
        self.terminal_mapped.clear();
        for orphan in crate::persistence::list_trellis_sessions() {
            if !sessions.contains(&orphan) {
                sessions.push(orphan);
            }
        }
        // Spawn every kill first, then wait for all of them under one bounded deadline, so a
        // hung shpool daemon can never block logout.
        for session in sessions {
            self.kill_terminal_session(&session);
        }
        self.finish_pending_session_kills(Duration::from_secs(3));
    }

    fn kill_terminal_session(&mut self, session: &str) {
        if !crate::persistence::is_trellis_session_name(session) {
            return;
        }
        match Command::new("shpool")
            .args(["kill", session])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => self.session_kills.push(child),
            Err(err) => warn!(session, error = %err, "failed ending shpool session"),
        }
    }

    /// Stops all further spawning (deferred relaunches, terminals, launcher) for the rest of this
    /// compositor's life. Called right after a reload checkpoint is saved.
    pub const fn freeze_spawns(&mut self) {
        self.spawns_frozen = true;
    }

    /// Re-enables spawning after a reload was cancelled (e.g. the session locked first).
    pub const fn unfreeze_spawns(&mut self) {
        self.spawns_frozen = false;
    }

    /// `true` while spawning is frozen for a committed reload.
    #[must_use]
    pub const fn spawns_frozen(&self) -> bool {
        self.spawns_frozen
    }

    /// Ends the shpool sessions of terminals that mapped a window earlier but have none now:
    /// they are closing (their process just hasn't exited yet), so a reload must not carry
    /// them over or leave them for orphan adoption.
    pub fn end_sessions_of_closing_terminals(&mut self) {
        let mapped = self.live_toplevel_client_pids();
        let closing: Vec<u32> = self
            .terminal_mapped
            .iter()
            .copied()
            .filter(|pid| i32::try_from(*pid).is_ok_and(|p| !mapped.contains(&p)))
            .collect();
        for pid in closing {
            let _ = self.terminal_mapped.remove(&pid);
            if let Some(session) = self.terminal_sessions.remove(&pid) {
                self.kill_terminal_session(&session);
            }
        }
    }

    /// Waits (up to `timeout`) for in-flight `shpool kill`s. Called before a reload so a
    /// terminal the user just closed is really gone and the next compositor doesn't reattach
    /// its session as an orphan.
    pub fn finish_pending_session_kills(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            self.session_kills
                .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
            if self.session_kills.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        warn!(
            pending = self.session_kills.len(),
            "shpool kill still running after the deadline; terminating it"
        );
        for mut child in std::mem::take(&mut self.session_kills) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Process IDs of clients that currently have a mapped toplevel.
    fn live_toplevel_client_pids(&self) -> std::collections::HashSet<i32> {
        self.state
            .toplevels
            .values()
            .filter_map(|t| {
                let client = self
                    .state
                    .display_handle
                    .get_client(t.surface.wl_surface().id())
                    .ok()?;
                client
                    .get_credentials(&self.state.display_handle)
                    .ok()
                    .map(|c| c.pid)
            })
            .collect()
    }

    /// Spawns relaunches whose old instance has exited (or whose wait timed out).
    fn run_ready_deferred_launches(&mut self) {
        if self.spawns_frozen || self.deferred_launches.is_empty() {
            return;
        }
        let now = Instant::now();
        let reconnected = self.live_toplevel_client_pids();
        let mut waiting = Vec::new();
        for launch in std::mem::take(&mut self.deferred_launches) {
            let old_alive = launch
                .old_pid
                .is_some_and(crate::persistence::process_alive);
            // The old instance reconnected on its own (e.g. Qt6 with QT_WAYLAND_RECONNECT=1
            // via the session wrapper's persistent socket): it survived, so never duplicate it.
            let survived = launch.old_pid.is_some_and(|pid| reconnected.contains(&pid));
            if !survived && old_alive && now < launch.deadline {
                waiting.push(launch);
                continue;
            }
            // Resolved either way: the old PID's restore slot must not linger, or a reused PID
            // could later be dropped into it.
            if !survived && let Some(old) = launch.old_pid {
                let _ = self.state.pending_restores.remove(&old);
            }
            if survived || !launch.spawn {
                continue;
            }
            if let Some(pid) = self.spawn_gui_app(&launch.saved) {
                if let Ok(pid_i32) = i32::try_from(pid) {
                    self.state.pending_restores.insert(pid_i32, launch.restore);
                }
                self.relaunched_apps.insert(pid, launch.saved);
            }
        }
        self.deferred_launches = waiting;
    }

    fn spawn_gui_app(&mut self, saved: &SavedGuiApp) -> Option<u32> {
        if self.spawns_frozen {
            return None;
        }
        let bin = saved.argv.first()?;
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new(bin);
        cmd.args(saved.argv.iter().skip(1))
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
            .env("MOZ_ENABLE_WAYLAND", "1")
            .env("QT_QPA_PLATFORM", "wayland;xcb")
            .env("QT_WAYLAND_RECONNECT", "1")
            .env("GDK_BACKEND", "wayland,x11")
            .env("SDL_VIDEODRIVER", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(ref disp) = self.state.x11_display {
            cmd.env("DISPLAY", disp);
        }
        if let Some(ref dir) = saved.cwd
            && dir.is_dir()
        {
            cmd.current_dir(dir);
        }
        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                info!(app_id = %saved.app_id, bin = %bin, pid, "re-launched saved GUI app on reload");
                self.spawned_children.push(child);
                Some(pid)
            }
            Err(err) => {
                warn!(app_id = %saved.app_id, bin = %bin, error = %err, "failed re-launching saved GUI app on reload");
                None
            }
        }
    }

    /// Spawns a Wayland terminal (`$TERMINAL`, `foot`, `kitty`, `alacritty`, or `konsole`)
    /// detached and wired directly into this compositor's `WAYLAND_DISPLAY` socket.
    pub fn spawn_terminal(&mut self) {
        let _ = self.spawn_terminal_in_dir(None);
    }

    /// Spawns the `Super+R` application launcher chosen by [`crate::launcher::plan_launcher`]:
    /// `[launcher] command` if set, else the themed `j4-dmenu-desktop` + `bemenu` menu, else
    /// (either tool missing from `PATH`, logged once) the `foot` + `trellis-shell --launcher`
    /// window. It gets the same Wayland/X11 environment as terminals, plus
    /// `BEMENU_BACKEND=wayland`, and is reaped like every spawned child.
    pub fn spawn_launcher(&mut self) {
        if self.spawns_frozen {
            return;
        }
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let path_var = std::env::var_os("PATH");
        let usage_log = crate::launcher::usage_log_path(
            std::env::var_os("XDG_STATE_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
        .filter(|log| {
            log.parent()
                .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        });
        let plan = crate::launcher::plan_launcher(
            self.state.core.config(),
            usage_log.as_deref(),
            |program| crate::launcher::program_on_path(program, path_var.as_deref()),
        );
        if let crate::launcher::LauncherKind::TerminalFallback { ref missing } = plan.kind
            && crate::launcher::first_fallback_warning()
        {
            warn!(
                ?missing,
                "Super+R: bemenu launcher unavailable; using the foot + trellis-shell --launcher fallback (install bemenu-wayland and j4-dmenu-desktop)"
            );
        }
        let Some(program) = plan.argv.first() else {
            return;
        };
        let mut cmd = Command::new(program);
        cmd.args(plan.argv.iter().skip(1))
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
            .env("MOZ_ENABLE_WAYLAND", "1")
            .env("QT_QPA_PLATFORM", "wayland;xcb")
            .env("QT_WAYLAND_RECONNECT", "1")
            .env("GDK_BACKEND", "wayland,x11")
            .env("SDL_VIDEODRIVER", "wayland")
            .env("BEMENU_BACKEND", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(ref disp) = self.state.x11_display {
            cmd.env("DISPLAY", disp);
        }
        match cmd.spawn() {
            Ok(child) => {
                info!(
                    pid = child.id(),
                    kind = ?plan.kind,
                    program = %program,
                    "spawned Super+R application launcher"
                );
                self.spawned_children.push(child);
            }
            Err(err) => {
                warn!(error = %err, program = %program, "failed to launch Super+R application launcher");
            }
        }
    }

    /// Overrides the program spawned for the `Super+N` quick-note popup (default:
    /// `trellis-shell` from `PATH`). Tests use it to run the binary under test.
    pub fn set_note_popup_program(&mut self, program: impl Into<PathBuf>) {
        self.note_popup_program = program.into();
    }

    /// Spawns the `Super+N` quick-note popup (`trellis-shell --note`, see
    /// [`crate::actions::note_popup_args`]) about `target`, the window focused when the chord
    /// was pressed. The configured `workshop.note_command` is handed over so the popup runs
    /// the same program the live config names.
    pub fn spawn_note_popup(&mut self, target: Option<&crate::actions::NoteTarget>) {
        if self.spawns_frozen || self.state.core.privacy_gate().is_active() {
            return;
        }
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let args = crate::actions::note_popup_args(
            target,
            &self.state.core.config().workshop.note_command,
        );
        let mut cmd = Command::new(&self.note_popup_program);
        cmd.args(&args)
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => {
                info!(
                    pid = child.id(),
                    target = ?target.map(|t| t.window_id),
                    "spawned Super+N quick-note popup"
                );
                self.spawned_children.push(child);
            }
            Err(err) => {
                warn!(error = %err, program = %self.note_popup_program.display(), "failed to launch Super+N quick-note popup");
            }
        }
    }

    /// Sends `xdg_toplevel::close` to every open quick-note popup (on Privacy Blackout).
    fn close_note_popups(&self) {
        let wm = self.state.core.export_wm_state();
        for tracked in self.state.toplevels.values() {
            if wm
                .windows
                .iter()
                .any(|w| w.id == tracked.window_id && w.app_id == NOTE_POPUP_APP_ID)
            {
                tracked.surface.send_close();
            }
        }
    }

    /// Spawns the Rhai `UiNode` slide-out drawer (`Super+D`) via `trellis-shell --drawer`.
    pub fn spawn_drawer(&mut self) {
        if self.spawns_frozen {
            return;
        }
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new("trellis-shell");
        cmd.arg("--drawer")
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(ref disp) = self.state.x11_display {
            cmd.env("DISPLAY", disp);
        }
        match cmd.spawn() {
            Ok(child) => {
                info!(pid = child.id(), "spawned Super+D Trellis Rhai drawer");
                self.spawned_children.push(child);
            }
            Err(err) => {
                warn!(error = %err, "failed to launch Super+D Trellis Rhai drawer");
            }
        }
    }

    /// Spawns the PAM + `fprintd` `ext-session-lock-v1` locker (`Super+Shift+L`), falling back
    /// automatically to `trellis-safe-shell --lock` if `trellis-shell` fails to spawn.
    pub fn spawn_screen_locker(&mut self) {
        // Before the locker is up, or the first letters of the password end up in the panel's
        // message box.
        self.hide_chat_panel();
        if self.spawns_frozen || self.state.is_session_locked() {
            return;
        }
        if !self.spawn_locker_binary("trellis-shell") {
            warn!("falling back to trellis-safe-shell --lock after primary locker spawn failure");
            let _ = self.spawn_locker_binary("trellis-safe-shell");
        }
    }

    fn spawn_locker_binary(&mut self, bin: &str) -> bool {
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new(bin);
        cmd.arg("--lock")
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_SESSION_TYPE", "wayland")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(child) => {
                info!(pid = child.id(), locker = bin, "spawned session locker");
                self.spawned_children.push(child);
                true
            }
            Err(err) => {
                warn!(error = %err, locker = bin, "failed to launch session locker");
                false
            }
        }
    }

    /// Runs the tool behind a volume, brightness or media key (see [`crate::media_keys`]).
    /// The child is reaped by [`Self::pump_once`]; a missing tool is logged, not fatal.
    pub fn run_media_key(&mut self, key: crate::media_keys::MediaKey) {
        // A media key is input: it wakes dark screens like any other key.
        self.state.notify_input_activity();
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"))
            .to_path_buf();
        for argv in key.also().into_iter().chain(std::iter::once(key.command())) {
            let Some((program, args)) = argv.split_first() else {
                continue;
            };
            let mut cmd = Command::new(program);
            cmd.args(args)
                .env("XDG_RUNTIME_DIR", &runtime_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            match cmd.spawn() {
                Ok(child) => self.spawned_children.push(child),
                Err(err) => warn!(error = %err, program, ?key, "media key tool is not available"),
            }
        }
    }

    /// Spawns the safe-mode recovery shell (`Super+Ctrl+Shift+R`) inside a floating terminal.
    pub fn spawn_safe_shell(&mut self) {
        if self.spawns_frozen {
            return;
        }
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut cmd = Command::new("foot");
        cmd.args([
            "-a",
            "trellis-safe-shell",
            "-T",
            "Trellis Safe Mode",
            "-w",
            "760x480",
            "-e",
            "trellis-safe-shell",
        ])
        .env("WAYLAND_DISPLAY", &self.socket_name)
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("XDG_SESSION_TYPE", "wayland")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if let Some(ref disp) = self.state.x11_display {
            cmd.env("DISPLAY", disp);
        }
        match cmd.spawn() {
            Ok(child) => {
                info!(
                    pid = child.id(),
                    "spawned Super+Ctrl+Shift+R safe-mode shell"
                );
                self.spawned_children.push(child);
            }
            Err(err) => {
                warn!(error = %err, "failed to launch Super+Ctrl+Shift+R safe-mode shell");
            }
        }
    }
    /// Spawns a terminal in `cwd` (see [`Self::spawn_terminal_session`]).
    pub fn spawn_terminal_in_dir(&mut self, cwd: Option<&Path>) -> Option<u32> {
        self.spawn_terminal_session(cwd, None)
    }

    /// Spawns a terminal, returning its PID.
    ///
    /// With terminal persistence enabled (and `shpool` installed) the terminal runs
    /// `shpool attach` on `session` (re-attaching a shell that survived a reload) or on a
    /// fresh session name; otherwise it is a plain terminal starting in `cwd`.
    pub fn spawn_terminal_session(
        &mut self,
        cwd: Option<&Path>,
        session: Option<&str>,
    ) -> Option<u32> {
        if self.spawns_frozen {
            return None;
        }
        let wanted_session = self
            .terminal_persistence
            .then(|| session.map_or_else(crate::persistence::new_session_name, str::to_owned));
        let runtime_dir = self
            .socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"));
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(term) = std::env::var("TERMINAL")
            && !term.trim().is_empty()
        {
            candidates.push(term);
        }
        for bin in ["foot", "kitty", "alacritty", "konsole", "wezterm"] {
            candidates.push(bin.to_owned());
        }
        for bin in candidates {
            let supports = crate::persistence::terminal_supports_sessions(&bin);
            if session.is_some() && self.terminal_persistence && !supports {
                // Reattaching an existing session needs a terminal that can host it; a plain
                // terminal would neither show the shell nor track it (and orphan adoption would
                // open another one at every startup).
                continue;
            }
            let session_name = wanted_session.clone().filter(|_| supports);
            let mut cmd = Command::new(&bin);
            if let Some(ref name) = session_name {
                cmd.args(crate::persistence::terminal_args_for_session(&bin, name));
            }
            cmd.env("WAYLAND_DISPLAY", &self.socket_name)
                .env("XDG_RUNTIME_DIR", runtime_dir)
                .env("XDG_SESSION_TYPE", "wayland")
                .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
                .env("MOZ_ENABLE_WAYLAND", "1")
                .env("QT_QPA_PLATFORM", "wayland;xcb")
                .env("QT_WAYLAND_RECONNECT", "1")
                .env("GDK_BACKEND", "wayland,x11")
                .env("SDL_VIDEODRIVER", "wayland")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(ref disp) = self.state.x11_display {
                cmd.env("DISPLAY", disp);
            }
            if let Some(dir) = cwd {
                cmd.current_dir(dir);
            }
            match cmd.spawn() {
                Ok(child) => {
                    let pid = child.id();
                    info!(terminal = %bin, pid, session = ?session_name, "spawned Wayland terminal");
                    if let Some(name) = session_name {
                        self.terminal_sessions.insert(pid, name);
                    }
                    self.spawned_children.push(child);
                    return Some(pid);
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    warn!(terminal = %bin, error = %err, "failed to launch terminal candidate");
                }
            }
        }
        warn!("no Wayland terminal emulator found (install `foot` or set $TERMINAL)");
        None
    }

    /// Forwards an XKB keycode (`evdev + 8`) to the currently focused Wayland client and flushes.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn forward_key_event(
        &mut self,
        xkb_keycode: u32,
        state: KeyState,
    ) -> Result<(), HeadlessError> {
        self.state.forward_key_event(xkb_keycode, state);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Injects a hardware evdev key press or release (`evdev_code + 8` XKB keycode) to the
    /// currently focused Wayland client and flushes immediately.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn inject_evdev_key(
        &mut self,
        evdev_code: u32,
        pressed: bool,
    ) -> Result<(), HeadlessError> {
        let state = if pressed {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        self.forward_key_event(evdev_code.saturating_add(8), state)
    }

    /// Applies relative pointer motion `(dx, dy)` and flushes outgoing `wl_pointer` events.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn handle_pointer_delta(&mut self, dx: f64, dy: f64) -> Result<(), HeadlessError> {
        self.state.handle_pointer_delta(dx, dy);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Moves pointer to absolute output coordinates `(x, y)` and flushes `wl_pointer` events.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn handle_pointer_absolute(&mut self, x: f64, y: f64) -> Result<(), HeadlessError> {
        self.state.handle_pointer_absolute(x, y);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Forwards a mouse button event (focusing clicked window on press) and flushes.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn handle_pointer_button(
        &mut self,
        button_code: u32,
        state: ButtonState,
    ) -> Result<(), HeadlessError> {
        self.state.handle_pointer_button(button_code, state);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Forwards a pointer scroll/axis event and flushes.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn handle_pointer_axis(
        &mut self,
        horiz: f64,
        vert: f64,
        source: AxisSource,
    ) -> Result<(), HeadlessError> {
        self.state.handle_pointer_axis(horiz, vert, source);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Fires pending `wl_surface::frame` callbacks and flushes clients so apps like `foot`
    /// repaint smoothly after every frame.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn send_frame_callbacks(&mut self) -> Result<(), HeadlessError> {
        self.state.send_frame_callbacks();
        self.display.flush_clients()?;
        Ok(())
    }

    /// Accepts any pending Wayland client connections, dispatches incoming Wayland protocol
    /// requests, and flushes outgoing events back to clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if Wayland socket dispatch or flush fails.
    pub fn pump_once(&mut self) -> Result<(), HeadlessError> {
        // Reap any exited child processes (`foot`, `trellis-launcher`) so they never linger as zombies.
        let mut exited = Vec::new();
        self.spawned_children.retain_mut(|child| {
            let alive = matches!(child.try_wait(), Ok(None));
            if !alive {
                exited.push(child.id());
            }
            alive
        });
        // A terminal that exited (window closed, shell exited) ends its shpool session, just
        // like closing a normal terminal. A reload never gets here: the compositor exits first.
        if !self.terminal_sessions.is_empty() {
            for pid in self.live_toplevel_client_pids() {
                if let Ok(pid) = u32::try_from(pid)
                    && self.terminal_sessions.contains_key(&pid)
                {
                    self.terminal_mapped.insert(pid);
                }
            }
        }
        self.session_kills
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        for pid in exited {
            let _ = self.relaunched_apps.remove(&pid);
            // A child that exited without mapping must not leave its restore slot behind for
            // a reused PID to fall into.
            if let Ok(pid_i32) = i32::try_from(pid) {
                let _ = self.state.pending_restores.remove(&pid_i32);
            }
            let was_mapped = self.terminal_mapped.remove(&pid);
            // After a reload checkpoint is saved, sessions belong to the next compositor.
            if let Some(session) = self.terminal_sessions.remove(&pid)
                && was_mapped
                && !self.spawns_frozen
            {
                self.kill_terminal_session(&session);
            }
        }
        self.run_ready_deferred_launches();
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
        if let Some((listener, _)) = &self.capture_listener {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = self.display.handle().insert_client(
                            stream,
                            Arc::new(TrellisClientData::capture_trusted()),
                        )?;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) => return Err(HeadlessError::Io(err)),
                }
            }
        }
        let _ = self.display.dispatch_clients(&mut self.state)?;
        self.state.tick_layout_transaction(Instant::now());
        self.state.resolve_pending_unlock();
        self.sync_chat_panel();
        self.poll_stay_awake_trigger();
        self.state.refresh_idle_inhibit();
        if self.state.tick_idle_notifications() {
            self.spawn_screen_locker();
        }
        self.state.enforce_capture_policy();
        if self.capture_rendering == CaptureRendering::Cpu {
            self.state.fulfill_pending_captures_cpu();
        }
        self.display.flush_clients()?;
        Ok(())
    }

    /// Binds the trusted capture socket next to the Wayland socket (named by
    /// [`trellis_proto::capture::capture_socket_name`], mode `0600`) and returns its path.
    ///
    /// Only clients that connect through it can see the screen-capture globals; see
    /// [`crate::capture`] for what that does and does not protect. Calling it again returns
    /// the existing path. A stale file at the path is replaced. The directory should be
    /// private (`0700`), as [`trellis_proto::runtime_paths::ensure_private_dir`] makes it, so
    /// nobody else can reach the socket in the moment before its mode is tightened.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if the path cannot be derived or the socket cannot be
    /// bound.
    pub fn enable_capture_socket(&mut self) -> Result<PathBuf, HeadlessError> {
        use std::os::unix::fs::PermissionsExt as _;
        if let Some((_, path)) = &self.capture_listener {
            return Ok(path.clone());
        }
        let dir = self.socket_path.parent().unwrap_or_else(|| Path::new("."));
        let path = trellis_proto::capture::capture_socket_path(dir, &self.socket_name).ok_or_else(
            || {
                HeadlessError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "no capture socket name for this Wayland display",
                ))
            },
        )?;
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        info!(socket = %path.display(), "serving screen capture to trusted tools");
        self.capture_listener = Some((listener, path.clone()));
        Ok(path)
    }

    /// The trusted capture socket's path, if [`Self::enable_capture_socket`] was called.
    #[must_use]
    pub fn capture_socket_path(&self) -> Option<&Path> {
        self.capture_listener
            .as_ref()
            .map(|(_, path)| path.as_path())
    }

    /// Chooses who renders captures: [`CaptureRendering::Cpu`] in [`Self::pump_once`] (the
    /// default), or [`CaptureRendering::Backend`]: a GPU backend that calls [`HeadlessWaylandState::take_pending_captures`] after each pump and
    /// then [`Self::flush_clients`].
    pub const fn set_capture_rendering(&mut self, rendering: CaptureRendering) {
        self.capture_rendering = rendering;
    }

    /// Sends queued Wayland events to clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing fails.
    pub fn flush_clients(&mut self) -> Result<(), HeadlessError> {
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
        if self.socket_ownership == SocketOwnership::Owned {
            let _ = std::fs::remove_file(&self.socket_path);
        }
        if let Some((_, path)) = &self.capture_listener {
            let _ = std::fs::remove_file(path);
        }
    }
}
