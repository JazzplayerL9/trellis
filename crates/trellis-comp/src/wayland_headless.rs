//! The Wayland and X11 server of Trellis, whatever shows its picture.
//!
//! [`HeadlessWaylandServer`] speaks to the programs, asks [`crate::CompositorCore`] where their
//! windows go, and says what is on the screen. It draws nothing and has no screen itself, hence
//! its name: the DRM backend and the window of `--nested` feed it with input and paint what it
//! lists, and with `--headless` nobody does. So the tests run the same server as the desktop,
//! in a `runtime_dir` of their own and without touching the user's session. (Niri has one path
//! for real and virtual outputs, too; Hyprland falls back to an output `HEADLESS-0`. See
//! `docs/RESEARCH_COMPOSITOR.md`.)
//!
//! # Which module has what
//! - **Windows:** `size_limits`, `dialogs`, `content`, `stacking`, `tab_strip`, `fullscreen`,
//!   `newcomer`, `show_desktop`, `x11_menus`, `popup_place`.
//! - **Changing the layout:** `layout_txn` (all windows at once), `motion_state`,
//!   `pointer_drag`, `window_keys`, `layout_folder`.
//! - **Keyboard and pointer:** `keyboard_focus`, `activation`, `pointer_target`,
//!   `pointer_constraint`, `client_cursor`.
//! - **Pictures:** `buffer_ingest` and `shm_store` (what the programs draw), `scene` (all there is
//!   to paint, in order), `base_frame`, `behind`, `frame_pacing`, `daylight_state`,
//!   `night_light_state`, `screen_power`.
//! - **Clipboard, capture and who may see what:** `selections`, `selection_policy`,
//!   `clipboard_keeper`, `capture_protocol`, `private_windows`.
//! - **Parts of Trellis that are programs of their own:** `layer_shell`, `bar_request`,
//!   `chat_panel`, `clipboard_list`, `key_sheet`, `zone_editor`,
//!   `power_menu`.
//! - **Starting programs, and finding their windows again:** `app_windows`, `ai_windows`,
//!   `command_terminal`, `terminal_apps`, `scene_windows`, `places`, `kept_title`,
//!   `crash_guard`.
//! - **Power:** `idle_inhibit`, `low_battery`, `power_press`.
//! - **Waking up when there is something to do:** `wake_fds`.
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
//!
//! # Client buffers and frame pacing
//! Every commit's buffer is copied into the store by the `buffer_ingest` submodule: only the
//! damaged rows of a `wl_shm` buffer when that is possible (`shm_store`). The `frame_pacing`
//! submodule decides which surfaces are on screen: only their commits ask for a redraw, and
//! only they get a frame callback per drawn frame; the others get one about once a second.

use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer as _, Format as DrmFormat};
use smithay::backend::input::{ButtonState, KeyState};
use smithay::input::keyboard::{FilterResult, KeyboardHandle, XkbConfig};
use smithay::input::pointer::{
    ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle, RelativeMotionEvent,
};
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
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Buffer as BufferCoord, Logical, Physical, Point, Rectangle, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction,
    with_states, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::{
    DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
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
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::viewporter::{ViewportCachedState, ViewporterState};
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Wm, XWaylandClientData};
use smithay::{
    delegate_compositor, delegate_dmabuf, delegate_layer_shell,
    delegate_output, delegate_seat, delegate_session_lock, delegate_shm, delegate_viewporter,
    delegate_xdg_decoration, delegate_xdg_shell, delegate_xwayland_shell,
};
use thiserror::Error;
use tracing::{debug, info, warn};
use trellis_proto::config::{BarEdge, RgbaColor};
use trellis_proto::{ProtoError, Rect, TrellisConfig, WmState};
use trellis_watch::laps::{Laps, Within};

use crate::actions::{
    ActionOutcome, CompositorAction, DRAWER_SHORTCUT, KeyModifiers, KeySymbol, NOTE_POPUP_APP_ID,
    WIDGETS_SHORTCUT,
};
use crate::headless_render::hit_test_bar_tag;
use crate::locked_hint::LockedHint;
use crate::logind::LogindBus;
use crate::reload::{
    ReloadCheckpoint, SavedGuiApp, SavedTerminal, resolve_client_cmdline, resolve_client_cwd,
    resolve_direct_cwd,
};
use crate::screensaver_bus::ScreenSaverBus;
use crate::scroll::Scroll;
use crate::tags::TagMask;
use crate::tracked::Tracked;
use crate::transaction::{LayoutTransactions, ReadyWhen};
use crate::workspace::{CompositorCore, NewWindowSpec, OutputInsets, WindowSpot};
use crate::xwayland_bridge::{TrackedX11Window, XWaylandRuntime, spawn_xwayland_runtime};

mod activation;
mod ai_windows;
mod app_windows;
mod base_frame;
mod behind;
mod buffer_ingest;
mod capture_protocol;
mod chat_panel;
mod client_cursor;
mod clipboard_keeper;
mod clipboard_list;
#[doc(hidden)]
pub use chat_panel::PointerLoss;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;

mod bar_request;
mod bar_state;
mod command_terminal;
mod content;
mod crash_guard;
mod daylight_state;
mod dialogs;
mod frame_pacing;
mod fullscreen;
mod gestures;
mod idle_inhibit;
mod kept_title;
mod key_sheet;
mod keyboard_focus;
mod keyboard_layout;
mod layer_shell;
mod layout_folder;
mod layout_txn;
mod low_battery;
mod motion_state;
mod newcomer;
mod night_light_state;
mod overlay_child;
mod places;
mod pointer_constraint;
mod pointer_drag;
mod pointer_target;
mod popup_place;
mod power_menu;
mod power_press;
mod private_windows;
mod scene;
pub mod scene_windows;
mod screen_power;
mod selection_policy;
mod selections;
mod shm_store;
mod show_desktop;
mod size_limits;
mod stacking;
mod tab_strip;
mod terminal_apps;
mod wake_fds;
mod window_keys;
mod x11_menus;
mod zone_editor;

pub use base_frame::BaseFrame;
pub use capture_protocol::{
    CaptureGlobal, CaptureLayer, CaptureObjectCounts, CaptureRenderError, CaptureSourceData,
    CaptureTarget, PendingCapture, ToplevelHandleData, WindowCaptureScene,
};
pub(crate) use content::x11_rect;
pub use frame_pacing::HIDDEN_FRAME_INTERVAL;
pub(crate) use key_sheet::{default_terminal, terminal_names};
pub use keyboard_focus::KeyboardFocus;
pub use layout_folder::user_layout_folder;
pub use pointer_constraint::PointerMotion;
pub(crate) use pointer_drag::DragRequest;
pub use scene::{NodeKind, SceneNode, SceneSurface, SurfaceContent};
pub use shm_store::{BufRect, BufferDamage};
pub use tab_strip::PixelSource;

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
    /// Set only for the connection made for the clipboard keeper
    /// ([`HeadlessWaylandServer::enable_clipboard_keeper`]), which shares it with the server.
    /// See `clipboard_keeper`.
    clipboard_keeper: Option<Arc<clipboard_keeper::Connection>>,
    /// Set only for the connection made for the window with the clipboard list, which gets it
    /// as it is started. See `clipboard_list`.
    clipboard_list: bool,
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
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        if let Some(connection) = &self.clipboard_keeper {
            connection.ended();
        }
        clipboard_keeper::note_client_gone();
    }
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
    /// Stamped anew on every commit that changes the frame, in place or not.
    pub revision: u64,
    /// Identity of this stored frame: unique among all frames ever stored, and kept through
    /// in-place (damage-limited) updates. Two frames with the same `instance` and the same
    /// [`BufferDamage::seq`] hold the same pixels.
    pub instance: u64,
    /// The client's buffer was `Xrgb8888`: every alpha byte is 255.
    pub opaque: bool,
    /// Which rectangles the last few in-place updates changed.
    pub damage: BufferDamage,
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
    /// Number of the commit that brought it: another number may mean other pixels, even in
    /// the same buffer.
    pub commit: u64,
}

/// Positioned GPU `dmabuf` surface ready for zero-copy GLES scanout compositing.
#[derive(Debug, Clone)]
pub struct DmabufSurfacePlacement {
    /// Underlying Linux DMA-BUF handle.
    pub dmabuf: Dmabuf,
    /// [`CommittedDmabuf::commit`].
    pub commit: u64,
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

struct TrackedToplevel {
    window_id: u64,
    surface: ToplevelSurface,
    /// The process of its client, which never changes.
    pid: Option<i32>,
    restored: bool,
    sizing: dialogs::Sizing,
    /// Set until it draws, if it came into the tiled layout.
    newcomer: Option<newcomer::Newcomer>,
    /// Its title from before the reload, until it gives itself another.
    kept_title: Option<kept_title::KeptTitle>,
}

/// Smithay compositor state bridging real Wayland protocol handlers onto [`CompositorCore`].
pub struct HeadlessWaylandState {
    /// Pure-Rust `dwl` tiling core.
    pub core: Tracked<CompositorCore>,
    display_handle: DisplayHandle,
    widget_program: private_windows::WidgetProgram,
    compositor_state: CompositorState,
    shm_state: ShmState,
    dmabuf_state: DmabufState,
    dmabuf_global: Option<DmabufGlobal>,
    _viewporter_state: ViewporterState,
    data_device_state: DataDeviceState,
    primary_selection_state: PrimarySelectionState,
    data_control_state: clipboard_keeper::DataControlState,
    /// The channel to the clipboard keeper, once
    /// [`HeadlessWaylandServer::enable_clipboard_keeper`] was given it.
    keeper: Option<clipboard_keeper::KeeperLink>,
    /// The selections as far as X11 programs have a part in them.
    pub(crate) x11_selections: selections::X11Selections,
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
    /// Our own X11 connection, for what Smithay's window manager does not read.
    pub(crate) x11_reader: Option<crate::xwayland_bridge::X11Reader>,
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
    /// The tabs above window groups.
    tab_strips: tab_strip::TabStrips,
    /// Frame callbacks owed although nothing will be drawn.
    frame_callbacks: frame_pacing::FrameCallbacks,
    /// What takes time while messages of programs are read.
    within: Within,
    /// Maps globally unique Wayland surface [`ObjectId`]s to tracked toplevels.
    toplevels: HashMap<ObjectId, TrackedToplevel>,
    /// `xdg_toplevel`s created but not yet initially committed, so not yet in the layout.
    ///
    /// Window rules need the `app_id`, which clients send after `get_toplevel` and before their
    /// initial commit. Mapping at `get_toplevel` tiled every rule-floated window (the `Super+N`
    /// note, the launcher) for an instant and resized every tiled neighbour twice. See
    /// [`Self::map_toplevel_on_initial_commit`].
    unmapped_toplevels: HashMap<ObjectId, ToplevelSurface>,
    /// Unmapped toplevels that asked to be fullscreen.
    fullscreen_on_map: std::collections::HashSet<ObjectId>,
    /// The fullscreen window as of the last layout that reached the screen.
    shown_cover: Option<u64>,
    /// Maps X11 window IDs to tracked `XWayland` windows (normal + override-redirect menus).
    pub(crate) x11_windows: HashMap<u32, TrackedX11Window>,
    /// Which of the override-redirect ones is in front of which.
    pub(crate) x11_menus: x11_menus::X11Menus,
    /// Tracks active `wlr-layer-shell` surfaces for verification and exclusive-zone calculation.
    layer_surfaces: Vec<LayerSurface>,
    /// A layer surface that did not close when it had to, and so lost its claim on the
    /// keyboard; see [`chat_panel`].
    overdue_layer: Option<ObjectId>,
    /// The `on_demand` layer surface the user gave the keyboard to; see [`layer_shell`].
    on_demand_layer: Option<WlSurface>,
    /// By namespace, the last chat panel and drawer that were focused for appearing.
    seen_panels: HashMap<&'static str, ObjectId>,
    /// Tracks `xdg_popup` trees (menus, dropdowns, tooltips) and their positions.
    popups: PopupManager,
    /// Active `ext-session-lock-v1` lock surfaces while the session is locked.
    lock_surfaces: Vec<LockSurface>,
    /// Whether an `ext-session-lock-v1` lock is currently active (fail-closed until unlock).
    session_locked: bool,
    /// Tells the session's process what guards the user ([`crash_guard`]).
    guard: crash_guard::GuardState,
    /// Held shortcut keys and the `Super+Tab` cycle; see `window_keys`.
    window_keys: window_keys::WindowKeyState,
    /// The keyboard shortcuts in effect.
    shortcuts: key_sheet::Shortcuts,
    keyboard_layout: keyboard_layout::KeyboardLayout,
    /// The lock we confirmed with `locked`; only it may end the session lock.
    confirmed_lock: Option<ConfirmedSessionLock>,
    /// Whether at least one lock surface has committed a frame during the active lock.
    lock_surface_committed: bool,
    /// Tracks `ext-idle-notify-v1` subscriptions and inactivity auto-lock state (`Send`-safe).
    idle_tracker: IdleTracker,
    /// `zwp_idle_inhibit_manager_v1` global (kept alive for clients).
    _idle_inhibit_state: IdleInhibitManagerState,
    /// Surfaces with a live `zwp_idle_inhibitor_v1` (one entry per inhibitor; see the
    /// `idle_inhibit` submodule).
    idle_inhibitors: Vec<WlSurface>,
    /// Requests over D-Bus to keep the screen on; live backends only.
    screensaver: Option<ScreenSaverBus>,
    /// Manual stay-awake level and its logind sleep blocker ([`crate::stay_awake`]).
    stay_awake: crate::stay_awake::StayAwake,
    /// The night light: its mode and the temperature the screens should show
    /// ([`crate::night_light`]).
    night_light: crate::night_light::NightLight,
    /// Whether the displays are dark, and the input swallowed while waking them.
    screen: crate::screen_power::ScreenPower,
    /// Automatic idle-lock requests so far ([`Self::idle_lock_requests`]).
    idle_lock_requests: u64,
    /// Most recently committed `wl_shm` pixel snapshots keyed by unique surface [`ObjectId`].
    shm_buffers: HashMap<ObjectId, CapturedShmBuffer>,
    /// What the compositor spent its work on; see [`crate::perf_stats`].
    pub(crate) perf: crate::perf_stats::PerfStats,
    /// Monotonic counter stamped onto newly captured `wl_shm` buffers for GPU texture caching.
    next_shm_revision: u64,
    /// Most recently committed GPU `dmabuf` buffers keyed by unique surface [`ObjectId`].
    dmabuf_buffers: HashMap<ObjectId, CommittedDmabuf>,
    /// Superseded `dmabuf` `WlBuffer`s released right after the next GLES frame finishes.
    retired_dmabuf_buffers: Vec<WlBuffer>,
    /// Where the windows from before a reload were.
    places: places::Places,
    /// What the terminals that are still to open were called, by process.
    pending_titles: HashMap<i32, kept_title::KeptTitle>,
    /// Windows of applications the AI started; they never take the keyboard from the user.
    ai_windows: ai_windows::AiWindows,
    scene_windows: scene_windows::SceneWindows,
    /// The shortcut of a program that was pressed and not carried out yet.
    app_asked: Option<crate::app_keys::AppAsked>,
    /// Screen-capture sessions, frames and the published window list.
    capture: capture_protocol::CaptureProtocolState,
    /// Layout transactions: tiled geometry changes reach the screen together (see
    /// [`crate::transaction`] and the `layout_txn` submodule).
    layout_txn: LayoutTransactions<layout_txn::ClosingSnapshot>,
    /// What each surface of a transaction member showed when the transaction started; drawn
    /// instead of its live buffer until the transaction commits.
    saved_buffers: HashMap<ObjectId, layout_txn::SavedBuffer>,
    /// Running window animations (see the `motion_state` submodule).
    motions: crate::look::motion::Motions<layout_txn::ClosingSnapshot>,
    /// Fixed animation time for tests ([`Self::set_motion_clock`]).
    motion_clock: Option<Instant>,
    /// The cached backdrop or wallpaper.
    backdrop: crate::look::backdrop::Backdrop,
    /// The window being moved or resized with the mouse.
    drag: pointer_drag::PointerDrag,
    /// Whether the modifiers of a shortcut that steps while they are held still are.
    hold: crate::hold_gesture::HoldGesture,
    /// Requests of windows for the focus.
    activation: activation::Activation,
    /// Kept for its global.
    _cursor_shapes: CursorShapeManagerState,
    /// Clients that hold the pointer.
    constraints: pointer_constraint::Constraints,
    gestures: gestures::Gestures,
    /// The pointer image the client under it chose.
    client_cursor: crate::cursor::CursorShape,
    /// Day or night (see the `daylight_state` submodule).
    light: daylight_state::Light,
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
        let (logical_width, logical_height) = logical_size(phys_width, phys_height, scale);
        let core = new_headless_core(config, logical_width, logical_height)?;

        let compositor_state = CompositorState::new::<Self>(dh);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        let keyboard = Self::add_keyboard(&mut seat, core.config())?;
        let pointer = seat.add_pointer();
        let _idle_notifier_global = dh.create_global::<Self, ExtIdleNotifierV1, _>(2, ());
        let output = create_headless_output(dh, phys_width, phys_height, scale);

        Ok(Self {
            shortcuts: key_sheet::Shortcuts::of(&core),
            keyboard_layout: keyboard_layout::KeyboardLayout::default(),
            core: Tracked::new(core),
            display_handle: dh.clone(),
            widget_program: private_windows::widget_program(),
            compositor_state,
            shm_state: ShmState::new::<Self>(dh, vec![]),
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            _viewporter_state: ViewporterState::new::<Self>(dh),
            data_device_state: DataDeviceState::new::<Self>(dh),
            primary_selection_state: PrimarySelectionState::new::<Self>(dh),
            data_control_state: clipboard_keeper::new_data_control_state(dh),
            keeper: None,
            x11_selections: selections::X11Selections::default(),
            seat_state,
            seat,
            keyboard,
            pointer,
            _output_manager_state: OutputManagerState::new_with_xdg_output::<Self>(dh),
            xdg_shell_state: XdgShellState::new::<Self>(dh),
            _xdg_decoration_state: XdgDecorationState::new::<Self>(dh),
            layer_shell_state: WlrLayerShellState::new::<Self>(dh),
            session_lock_state: SessionLockManagerState::new::<Self, _>(dh, |_client| true),
            xwayland_shell_state: XWaylandShellState::new::<Self>(dh),
            xwm: None,
            x11_display: None,
            x11_reader: None,
            output,
            output_size: (logical_width, logical_height),
            output_scale: scale,
            pointer_pos: middle_of(logical_width, logical_height),
            next_serial: 1,
            start_time: Instant::now(),
            surface_dirty: true,
            redraw_hints: RedrawHints::default(),
            tab_strips: tab_strip::TabStrips::default(),
            frame_callbacks: frame_pacing::FrameCallbacks::default(),
            within: Within::default(),
            toplevels: HashMap::new(),
            unmapped_toplevels: HashMap::new(),
            fullscreen_on_map: std::collections::HashSet::new(),
            shown_cover: None,
            x11_windows: HashMap::new(),
            x11_menus: x11_menus::X11Menus::default(),
            layer_surfaces: Vec::new(),
            overdue_layer: None,
            on_demand_layer: None,
            seen_panels: HashMap::new(),
            popups: PopupManager::default(),
            lock_surfaces: Vec::new(),
            session_locked: false,
            guard: crash_guard::GuardState::default(),
            window_keys: window_keys::WindowKeyState::default(),
            confirmed_lock: None,
            lock_surface_committed: false,
            idle_tracker: IdleTracker::new(),
            _idle_inhibit_state: IdleInhibitManagerState::new::<Self>(dh),
            idle_inhibitors: Vec::new(),
            screensaver: None,
            stay_awake: crate::stay_awake::StayAwake::default(),
            night_light: crate::night_light::NightLight::default(),
            screen: crate::screen_power::ScreenPower::new(Instant::now()),
            idle_lock_requests: 0,
            shm_buffers: HashMap::new(),
            perf: crate::perf_stats::PerfStats::default(),
            next_shm_revision: 0,
            dmabuf_buffers: HashMap::new(),
            retired_dmabuf_buffers: Vec::new(),
            places: places::Places::default(),
            pending_titles: HashMap::new(),
            ai_windows: ai_windows::AiWindows::default(),
            scene_windows: scene_windows::SceneWindows::default(),
            app_asked: None,
            capture: capture_protocol::CaptureProtocolState::new(dh),
            layout_txn: LayoutTransactions::new(),
            saved_buffers: HashMap::new(),
            motions: crate::look::motion::Motions::default(),
            motion_clock: None,
            backdrop: crate::look::backdrop::Backdrop::default(),
            drag: pointer_drag::PointerDrag::default(),
            hold: crate::hold_gesture::HoldGesture::default(),
            activation: activation::Activation::new(dh),
            _cursor_shapes: CursorShapeManagerState::new::<Self>(dh),
            constraints: pointer_constraint::Constraints::new(dh),
            gestures: gestures::Gestures::new(dh),
            client_cursor: crate::cursor::CursorShape::default(),
            light: daylight_state::Light::default(),
        })
    }

    /// Gives `seat` its keyboard, with the key repeat from the settings.
    fn add_keyboard(
        seat: &mut Seat<Self>,
        config: &TrellisConfig,
    ) -> Result<KeyboardHandle<Self>, HeadlessError> {
        let repeat_delay = i32::from(config.input.repeat_delay_ms);
        let repeat_rate = i32::from(config.input.repeat_rate);
        seat.add_keyboard(XkbConfig::default(), repeat_delay, repeat_rate)
            .map_err(|err| HeadlessError::WaylandInit(format!("add_keyboard failed: {err}")))
    }

    fn alloc_serial(&mut self) -> Serial {
        let s = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1);
        Serial::from(s)
    }

    /// The time of an input event now. It wraps around after 49.7 days, as clients expect.
    fn elapsed_ms(&self) -> u32 {
        let wrapped = self.start_time.elapsed().as_millis() & u128::from(u32::MAX);
        u32::try_from(wrapped).unwrap_or_default()
    }

    /// The performance counters since they were last reported (see [`crate::perf_stats`]).
    #[must_use]
    pub const fn perf_stats(&self) -> &crate::perf_stats::PerfStats {
        &self.perf
    }

    /// The performance counters, for backends to add to and to report.
    pub const fn perf_stats_mut(&mut self) -> &mut crate::perf_stats::PerfStats {
        &mut self.perf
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
        self.lock_is_over();
        // Re-arm inactivity tracking on unlock (e.g., after fingerprint unlock with no keyboard events).
        self.idle_tracker.last_input_activity = Instant::now();
        self.idle_tracker.lock_triggered = false;
        self.light_unlocked_screens();
        self.settle_x11_selections();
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

    /// Synchronizes `wl_keyboard`, `X11Wm` activation, and selection (clipboard, primary) focus
    /// with [`CompositorCore`]'s currently focused window.
    pub fn sync_keyboard_focus(&mut self) {
        let focus = if self.session_locked {
            let lock = self.lock_surfaces.last();
            lock.map(|ls| KeyboardFocus::Wayland(ls.wl_surface().clone()))
        } else {
            let focused_id = self.core.focused_window_id();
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
            layer.map(KeyboardFocus::Wayland).or_else(|| {
                focused_id.and_then(|wid| {
                    self.toplevels
                        .values()
                        .find(|t| t.window_id == wid)
                        .map(|t| KeyboardFocus::Wayland(t.surface.wl_surface().clone()))
                        .or_else(|| {
                            self.x11_windows
                                .values()
                                .find(|x| x.window_id == Some(wid))
                                .and_then(|x| Some((x.surface.clone(), x.surface.wl_surface()?)))
                                .map(|(window, surface)| {
                                    KeyboardFocus::X11(Box::new(window), surface)
                                })
                        })
                })
            })
        };
        // While locked nobody is offered a selection, the lock screen neither.
        let focused_client = focus
            .as_ref()
            .filter(|_| !self.session_locked)
            .and_then(|focus| self.display_handle.get_client(focus.surface().id()).ok());
        selections::set_selection_focus(&self.display_handle, &self.seat, focused_client);

        let serial = self.alloc_serial();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, focus, serial);
        self.refresh_constraint();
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
        self.shortcuts.follow_settings(&self.core);
        self.ask_for_light();
        self.night_light.look_again();
        self.keyboard.change_repeat_info(repeat_rate, repeat_delay);
        self.follow_keyboard_settings();
        self.idle_tracker.lock_triggered = false;
        self.idle_tracker.last_input_activity = Instant::now();
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
        Ok(())
    }

    /// Offers the layouts of `registry` from now on. Shortcuts may name one of them.
    fn take_layout_registry(&mut self, registry: trellis_layout::Registry) {
        self.core.set_layout_registry(registry);
        self.shortcuts.follow_settings(&self.core);
        self.push_all_toplevel_configures();
        self.surface_dirty = true;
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

    /// Whether an `ext-session-lock-v1` lock is active.
    #[must_use]
    pub const fn session_locked(&self) -> bool {
        self.session_locked
    }

    /// Records fresh user input activity, waking dark displays and any idled
    /// `ext_idle_notification_v1` timers.
    pub fn notify_input_activity(&mut self) {
        let now = Instant::now();
        self.wake_screens();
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
    ///
    /// A key that wakes a dark screen is swallowed (see [`crate::screen_power`]).
    pub fn forward_key_event(&mut self, xkb_keycode: u32, state: KeyState) {
        if state == KeyState::Released {
            // Before anything can swallow the key: a gesture must not outlive its modifiers,
            // and the letter of a shortcut, kept back below, can be tapped again.
            self.hold_sees_release(xkb_keycode);
        }
        if self.keeps_back_key(xkb_keycode, state) {
            return;
        }
        if state == KeyState::Pressed {
            self.note_press();
        }
        if self.key_wakes_or_is_swallowed(xkb_keycode, state) {
            return;
        }
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let keyboard = self.keyboard.clone();
        if state == KeyState::Pressed {
            self.note_press_goes_to(self.keyboard_surface(), serial);
        }
        let _ = keyboard.input(self, xkb_keycode.into(), state, serial, time, |_, _, _| {
            FilterResult::<()>::Forward
        });
        if state == KeyState::Pressed {
            self.key_may_free_pointer();
        }
        self.window_switch_follows_keys();
    }

    /// Applies relative pointer motion `(dx, dy)` (e.g., from `libinput` on `--drm`) and
    /// forwards `wl_pointer::motion` to the surface under the cursor.
    pub fn handle_pointer_delta(&mut self, dx: f64, dy: f64) {
        self.handle_pointer_motion(&PointerMotion {
            delta: (dx, dy),
            unaccelerated: (dx, dy),
            utime: self.elapsed_us(),
        });
    }

    /// Moves the pointer to absolute output coordinates `(x, y)` (clamped to output bounds)
    /// and forwards `wl_pointer::motion` to the surface under the cursor.
    pub fn handle_pointer_absolute(&mut self, x: f64, y: f64) {
        let motion = self.motion_to(x, y);
        self.move_pointer((x, y), &motion);
    }

    /// Moves the pointer to `to`, or as near as the screen and a client that holds it allow.
    /// `motion` is what the device did.
    fn move_pointer(&mut self, to: (f64, f64), motion: &RelativeMotionEvent) {
        self.note_pointer_motion();
        let Some((x, y)) = self.constrain(to) else {
            self.send_locked_motion(motion);
            return;
        };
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
        if self.drag_moves() {
            return;
        }

        // Sloppy focus-follows-mouse: entering another window immediately focuses it while
        // drifting into gaps or the top status bar preserves the last focused window.
        if self.core.config().input.focus_follows_mouse
            && !self.session_locked
            && let Some(win_id) = self.window_id_under_pointer()
            && self.core.focused_window_id() != Some(win_id)
        {
            self.core.focus_window(Some(win_id));
            self.sync_keyboard_focus();
            self.push_all_toplevel_configures();
            // Focus borders live in the base frame.
            self.surface_dirty = true;
        }

        self.send_pointer_position(Some(motion));
    }

    /// Open `xdg_popup` surfaces of windows visible on the active tags, bottom-to-top, with
    /// the logical position of each popup's *surface* origin.
    ///
    /// Same placement rule as Smithay's desktop renderer: window position + popup offset
    /// (relative to the parent's window geometry) - the popup's own geometry origin. Behind a
    /// fullscreen window there are none. Each comes with its window.
    fn visible_popups(&self) -> Vec<(WlSurface, Point<i32, Logical>, WindowSpot)> {
        if self.session_locked || self.toplevels.is_empty() {
            return Vec::new();
        }
        let active_tags = self.core.shown_tags();
        let cover = self.fullscreen_cover();
        let mut out = Vec::new();
        let stacked = self.stacked(self.core.spots().collect());
        for level in [0, 1] {
            for &spot in &stacked {
                if self.stack_level(spot, cover) != Some(level)
                    || (spot.tag_mask & active_tags) == 0
                {
                    continue;
                }
                let Some(tracked) = self.toplevels.values().find(|t| t.window_id == spot.id) else {
                    continue;
                };
                let client = self.client_rect(tracked.surface.wl_surface(), spot.geometry);
                let win_loc = Point::<i32, Logical>::from((client.x, client.y));
                for (popup, offset) in
                    PopupManager::popups_for_surface(tracked.surface.wl_surface())
                {
                    if !self.popup_is_mapped(popup.wl_surface()) {
                        continue;
                    }
                    let origin = win_loc + offset - popup.geometry().loc;
                    out.push((popup.wl_surface().clone(), origin, spot));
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
    /// `None` where a layer surface drawn above the popups takes the pointer.
    fn popup_under_pointer(&self) -> Option<(WlSurface, Point<f64, Logical>)> {
        let (px, py) = self.pointer_pos;
        if self.free_layer_under_pointer(px, py, true).is_some() {
            return None;
        }
        self.visible_popups()
            .into_iter()
            .rev()
            .find_map(|(surface, origin, _)| {
                let popup = self.popups.find_popup(&surface)?;
                let geo = popup.geometry();
                let x0 = f64::from(origin.x.saturating_add(geo.loc.x));
                let y0 = f64::from(origin.y.saturating_add(geo.loc.y));
                let inside = px >= x0
                    && py >= y0
                    && px < x0 + f64::from(geo.size.w.max(0))
                    && py < y0 + f64::from(geo.size.h.max(0));
                inside.then(|| self.surface_under_pointer(surface, origin))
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

    /// Refreshes `wl_pointer` enter/leave focus at the current pointer position without
    /// moving the cursor (ensures newly mapped windows receive clicks immediately).
    pub fn sync_pointer_focus(&mut self) {
        self.send_pointer_position(None);
    }

    /// Tells the client under the pointer where it is, and with `motion` how it got there.
    fn send_pointer_position(&mut self, motion: Option<&RelativeMotionEvent>) {
        let (cx, cy) = self.pointer_pos;
        // While a window is dragged, no client has the pointer.
        let focus = (!self.is_dragging())
            .then(|| self.hit_under_pointer())
            .flatten()
            .and_then(|hit| hit.surface);
        let pointer = self.pointer.clone();
        let telling = focus.clone().map(|(to, at)| (to, at, (cx, cy)));
        // A client is not told of a motion that did not happen (as in wlroots, MIT,
        // `wlr_seat_pointer_send_motion`): with a button held it would take a click for a drag.
        if motion.is_none()
            && telling == self.drag.last_told
            && pointer.current_focus() == focus.as_ref().map(|(to, _)| to.clone())
        {
            self.refresh_constraint();
            return;
        }
        self.drag.last_told = telling;
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: Point::from((cx, cy)),
                serial,
                time,
            },
        );
        if let Some(motion) = motion {
            pointer.relative_motion(self, None, motion);
        }
        pointer.frame(self);
        self.refresh_constraint();
    }

    /// Handles a mouse button press/release (switching status-bar workspace tags or focusing
    /// the clicked window on press) and forwards `wl_pointer::button` to the Wayland surface
    /// under the cursor.
    pub fn handle_pointer_button(&mut self, button_code: u32, state: ButtonState) {
        if state == ButtonState::Pressed {
            self.note_press();
        }
        if self.button_wakes_or_is_swallowed(button_code, state)
            || self.drag_takes_button(button_code, state)
            || (state == ButtonState::Released && self.release_on_tab(button_code))
        {
            return;
        }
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
                // An overlay drawn over the bar (a menu, a launcher) gets the click instead.
                && self
                    .free_layer_under_pointer(self.pointer_pos.0, self.pointer_pos.1, true)
                    .is_none()
                && self.fullscreen_cover().is_none()
            {
                self.core.view_tags(mask);
                self.release_on_demand_layer();
                self.sync_keyboard_focus();
                self.sync_pointer_focus();
                self.push_all_toplevel_configures();
                self.surface_dirty = true;
                return;
            }

            if !self.super_held() && self.press_on_tab(button_code) {
                return;
            }

            match self.hit_under_pointer() {
                Some(PointerHit {
                    window: Some(win_id),
                    ..
                }) => {
                    let raised = self.core.raise_window(win_id);
                    let released = self.release_on_demand_layer();
                    if released || raised || self.core.focused_window_id() != Some(win_id) {
                        self.core.focus_window(Some(win_id));
                        self.sync_keyboard_focus();
                        self.push_all_toplevel_configures();
                        self.surface_dirty = true;
                    }
                    if self.begin_super_drag(win_id, button_code) {
                        return;
                    }
                }
                Some(PointerHit {
                    surface: Some((surface, _)),
                    ..
                }) => self.focus_on_demand_layer(&surface),
                _ => {}
            }
        }

        if state == ButtonState::Pressed {
            self.click_may_hold_pointer();
        }
        self.sync_pointer_focus();
        let serial = self.alloc_serial();
        let time = self.elapsed_ms();
        let pointer = self.pointer.clone();
        if state == ButtonState::Pressed {
            self.note_press_goes_to(pointer.current_focus(), serial);
        }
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

    /// Finds any visible window at `pointer_pos`.
    fn window_id_under_pointer(&self) -> Option<u64> {
        // Same hit test that delivers pointer events, so the window that gets focus on click
        // is always the one receiving the click. Popups/menus and override-redirect windows
        // report `None`, so clicking a menu never focuses a window underneath.
        self.hit_under_pointer().and_then(|hit| hit.window)
    }

    /// Forwards a pointer scroll/axis event to the Wayland surface under the cursor.
    pub fn handle_pointer_axis(&mut self, scroll: &Scroll) {
        let wakes = self.screens_dark();
        self.notify_input_activity();
        if wakes {
            return;
        }
        if self.scroll_on_tabs(scroll) {
            return;
        }
        let Some(frame) = scroll.frame(self.elapsed_ms()) else {
            return;
        };
        let pointer = self.pointer.clone();
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Politely asks window `id` to close (`xdg_toplevel::close`, or `WM_DELETE_WINDOW` for
    /// X11 windows that support it). Returns `false` if it has no such window.
    pub(crate) fn ask_to_close(&self, id: u64) -> bool {
        if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == id) {
            tracked.surface.send_close();
            return true;
        }
        self.x11_windows
            .values()
            .find(|x| x.window_id == Some(id))
            .is_some_and(|x11| x11.surface.close().is_ok())
    }

    /// What the pointer is on: the topmost lock surface, menu, panel or window.
    fn hit_under_pointer(&self) -> Option<PointerHit> {
        if self.session_locked {
            return self
                .lock_surfaces
                .last()
                .map(|ls| PointerHit::other(ls.wl_surface().clone(), Point::from((0.0, 0.0))));
        }

        let (px, py) = self.pointer_pos;
        // 0. Other `top`/`overlay` layer surfaces (the `Super+R` menu) are drawn last, above
        // popups and everything else.
        if let Some((surface, origin)) = self.free_layer_under_pointer(px, py, true) {
            return Some(PointerHit::other(surface, origin));
        }
        if let Some((popup, origin)) = self.popup_under_pointer() {
            return Some(PointerHit::other(popup, origin));
        }
        let active_tags = self.core.shown_tags();
        let cover = self.fullscreen_cover();

        // 1. Unmanaged X11 override-redirect popups/menus (e.g., VLC dropdown menus) sit topmost.
        let menus_hidden = self.hides_x11_menus();
        for x11 in self.x11_menus_from_back().rev() {
            if menus_hidden {
                break;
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
                return Some(PointerHit::other(wl, Point::from((x0, y0))));
            }
        }

        // 2. Top/bottom `wlr-layer-shell` status bar (`trellis-shell --layer-shell`) so
        // clickable & scrollable right-side widgets (Audio, Power, Tools) receive `wl_pointer`.
        // A fullscreen window covers it.
        if cover.is_none()
            && let Some(ls) = self.trellis_bar_layer()
        {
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
                    return Some(PointerHit::other(
                        ls.wl_surface().clone(),
                        Point::from((0.0, bar_y)),
                    ));
                }
            }
        }

        // 3. Managed Wayland and XWayland windows (floating above tiled; or the fullscreen window
        // and what rose above it).
        let stacked = self.stacked(self.core.spots().collect());
        for level in [1, 0] {
            for &spot in stacked.iter().rev() {
                if self.stack_level(spot, cover) == Some(level)
                    && (spot.tag_mask & active_tags) != 0
                    && (contains(spot.geometry, px, py) || self.is_on_strip_of(spot.id))
                    && let Some(hit) = self.hit_on_window(spot)
                {
                    return Some(hit);
                }
            }
        }
        // 4. `bottom`/`background` layer surfaces (the desktop widgets), under every window.
        self.free_layer_under_pointer(px, py, false)
            .map(|(surface, origin)| PointerHit::other(surface, origin))
    }

    /// The hit on the window at `spot`, which the pointer is in. `None` for an X11 window that
    /// has no surface yet.
    fn hit_on_window(&self, spot: WindowSpot) -> Option<PointerHit> {
        let tracked = self.toplevels.values().find(|t| t.window_id == spot.id);
        if let Some(tracked) = tracked {
            let offset = xdg_geometry_offset(&tracked.surface);
            let root = tracked.surface.wl_surface().clone();
            let client = self.client_rect(&root, spot.geometry);
            return Some(self.window_hit(spot.id, client, root, offset));
        }
        let mut x11 = self.x11_windows.values();
        let window = x11.find(|x| x.window_id == Some(spot.id))?;
        let root = window.surface.wl_surface()?;
        let client = self.content_rect(spot.geometry);
        Some(self.window_hit(spot.id, client, root, Point::from((0, 0))))
    }

    /// Which windows to look at first: `1` for those above, `0` for those below, `None` for one
    /// hidden behind `cover`.
    fn stack_level(&self, window: WindowSpot, cover: Option<u64>) -> Option<u8> {
        if cover.is_none() {
            return Some(u8::from(window.floating));
        }
        if cover == Some(window.id) {
            return Some(0);
        }
        self.core.is_above_fullscreen(window.id).then_some(1)
    }

    /// The hit on a window whose frame the pointer is in and whose client is at `client`. On the
    /// border, or the black around a small fullscreen client, that is the window but none of
    /// its surfaces: a client only hears about the pointer over its content.
    fn window_hit(
        &self,
        window: u64,
        client: Rect,
        root: WlSurface,
        geometry_offset: Point<i32, Logical>,
    ) -> PointerHit {
        let (px, py) = self.pointer_pos;
        let origin = Point::<i32, Logical>::from((client.x, client.y)) - geometry_offset;
        PointerHit {
            window: Some(window),
            surface: contains(client, px, py).then(|| self.surface_under_pointer(root, origin)),
        }
    }

    /// Pushes every tiled/floating window's authoritative [`Rect`] from [`CompositorCore`]
    /// back to its Wayland `xdg_toplevel` or `XWayland` `X11Surface`.
    ///
    /// A Wayland toplevel gets a `configure` only if its size or states (activated, fullscreen,
    /// tiled edges) differ from what it was last sent, or if it has not had its first configure yet.
    ///
    /// Every call also reports the layout to the layout transaction (see
    /// [`crate::transaction`]): resized tiled windows keep being drawn at their previous
    /// geometry until they answer these configures or the transaction times out.
    pub(crate) fn push_all_toplevel_configures(&mut self) {
        self.settle_newcomers();
        let wm = self.core.export_wm_state();
        let mut waits: HashMap<u64, ReadyWhen> = HashMap::new();
        for tracked in self.toplevels.values() {
            if self.holds_neighbour(tracked.window_id) {
                continue;
            }
            if self.core.is_behind_tab(tracked.window_id) {
                // It keeps its size until it is shown, but knows that it is not in use.
                tracked.surface.with_pending_state(|state| {
                    state.states.unset(xdg_toplevel::State::Activated);
                });
                if tracked.surface.is_initial_configure_sent() {
                    let _ = tracked.surface.send_pending_configure();
                }
                continue;
            }
            if let Some(summary) = wm.windows.iter().find(|w| w.id == tracked.window_id) {
                let content = self.content_rect(self.configured_frame(summary));
                let is_resizing = self.is_resizing(summary.id);
                let w = i32::try_from(content.width).unwrap_or(0);
                let h = i32::try_from(content.height).unwrap_or(0);
                let is_focused = wm.focused_window_id == Some(tracked.window_id);
                let is_tiled = !summary.floating && !summary.fullscreen;
                let chooses_size = tracked.sizing == dialogs::Sizing::Asked
                    && summary.floating
                    && !summary.fullscreen;
                tracked.surface.with_pending_state(|state| {
                    state.size = (!chooses_size).then(|| Size::from((w, h)));
                    pointer_drag::set_resizing(state, is_resizing);
                    for (is, on) in [
                        (xdg_toplevel::State::Activated, is_focused),
                        (xdg_toplevel::State::Fullscreen, summary.fullscreen),
                        (xdg_toplevel::State::TiledLeft, is_tiled),
                        (xdg_toplevel::State::TiledRight, is_tiled),
                        (xdg_toplevel::State::TiledTop, is_tiled),
                        (xdg_toplevel::State::TiledBottom, is_tiled),
                    ] {
                        if on {
                            state.states.set(is);
                        } else {
                            state.states.unset(is);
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
            let Some(win_id) = x11.window_id.filter(|id| !self.holds_neighbour(*id)) else {
                continue;
            };
            if let Some(summary) = wm.windows.iter().find(|w| w.id == win_id) {
                let content = self.content_rect(summary.geometry);
                let is_focused = wm.focused_window_id == Some(win_id);
                // X11 has no configure serials: a window that grows is ready once it commits a
                // buffer of its new size. One that only shrinks need not redraw (X11 gets no
                // `Expose` for a shrink) and its old buffer, clipped, already fills the smaller
                // tile, so nothing waits for it. `Xwayland` may also have committed the right
                // buffer before the window mapped.
                let target = (content.width.max(1), content.height.max(1));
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
                if x11.surface.is_fullscreen() != summary.fullscreen {
                    let _ = x11.surface.set_fullscreen(summary.fullscreen);
                }
                let _ = x11.surface.configure(x11_rect(content));
                let _ = x11.surface.set_activated(is_focused);
                if is_focused && let Some(ref mut xwm) = self.xwm {
                    let _ = xwm.raise_window(&x11.surface);
                }
            }
        }
        self.note_resize_configure(&waits);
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
        self.end_drag();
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

    /// Returns `true` if `zwp_linux_dmabuf_v1` has been advertised on this Wayland display.
    #[must_use]
    pub const fn has_dmabuf_global(&self) -> bool {
        self.dmabuf_global.is_some()
    }

    /// The `wl_shm` frame drawn for window `window_id`'s main surface right now (the saved
    /// one while the window is a member of a pending layout transaction), if it has one.
    #[must_use]
    pub fn window_shm_buffer(&self, window_id: u64) -> Option<&CapturedShmBuffer> {
        let surface_id = self
            .toplevels
            .iter()
            .find_map(|(id, tracked)| (tracked.window_id == window_id).then(|| id.clone()))
            .or_else(|| {
                self.x11_windows.values().find_map(|x11| {
                    x11.window_id
                        .filter(|id| *id == window_id)
                        .and_then(|_| x11.surface.wl_surface())
                        .map(|wl| wl.id())
                })
            })?;
        self.shm_for(&surface_id)
    }

    /// Returns `true` if `source` still has pixels in memory (used to prune stale entries from
    /// the GPU SHM texture cache).
    #[must_use]
    pub fn has_shm_buffer(&self, source: &PixelSource) -> bool {
        match source {
            PixelSource::Client(id) => {
                self.shm_buffers.contains_key(id) || self.transaction_keeps_surface(id)
            }
            PixelSource::TabStrip(first) => self.has_tab_strip(*first),
        }
    }

    /// Computes physical `(cursor_x, cursor_y, cursor_scale)` for the software pointer image:
    /// where its top-left corner goes.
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
        let hotspot = self.cursor_shape().hotspot();
        let scaled_ptr_x = (self.pointer_pos.0 * f64::from(out_scale)).floor();
        let scaled_ptr_y = (self.pointer_pos.1 * f64::from(out_scale)).floor();
        let cursor_x = format!("{scaled_ptr_x:.0}").parse::<i32>().unwrap_or(0);
        let cursor_y = format!("{scaled_ptr_y:.0}").parse::<i32>().unwrap_or(0);
        (
            cursor_x.saturating_sub_unsigned(hotspot.0.saturating_mul(cursor_scale)),
            cursor_y.saturating_sub_unsigned(hotspot.1.saturating_mul(cursor_scale)),
            cursor_scale,
        )
    }

    /// The place the pointer image takes, physical pixels.
    #[must_use]
    pub fn cursor_rect(&self) -> Rect {
        let (x, y, scale) = self.physical_cursor_geometry();
        let (width, height) = self.cursor_shape().size();
        Rect {
            x,
            y,
            width: width.saturating_mul(scale).max(16),
            height: height.saturating_mul(scale).max(16),
        }
    }

    /// Renders a tiny transparent RGBA cursor sprite (`(sprite_fb, phys_x, phys_y)`) for GPU
    /// overlay compositing on top of `dmabuf` windows.
    #[must_use]
    pub fn render_cursor_sprite(&self) -> (crate::headless_render::Framebuffer, i32, i32) {
        let (cursor_x, cursor_y, cursor_scale) = self.physical_cursor_geometry();
        let shape = self.cursor_shape();
        let Rect {
            width: sprite_w,
            height: sprite_h,
            ..
        } = self.cursor_rect();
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
        shape.draw(&mut sprite, 0, 0, cursor_scale);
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

/// What the pointer is on.
struct PointerHit {
    /// The window, if it is one: what a click or focus-follows-mouse focuses.
    window: Option<u64>,
    /// The surface to send pointer events to and its origin; `None` on a border.
    surface: Option<(WlSurface, Point<f64, Logical>)>,
}

impl PointerHit {
    /// A menu, panel or lock surface.
    const fn other(surface: WlSurface, origin: Point<f64, Logical>) -> Self {
        Self {
            window: None,
            surface: Some((surface, origin)),
        }
    }
}

/// `true` if the logical point `(x, y)` is in `rect`.
pub(crate) fn contains(rect: trellis_proto::Rect, x: f64, y: f64) -> bool {
    let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
    x >= x0 && y >= y0 && x < x0 + f64::from(rect.width) && y < y0 + f64::from(rect.height)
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
        commit: committed.commit,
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
        let surf_id = surface.wl_surface().id();
        let (title, app_id) = read_toplevel_metadata(&surface);
        let pid = self
            .display_handle
            .get_client(surf_id.clone())
            .ok()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .map(|creds| creds.pid);
        let (may_focus, owner) = self.focus_on_map(pid, app_id.as_deref().unwrap_or_default());
        let mut kept_title = pid.and_then(|pid| self.pending_titles.remove(&pid));
        let title = kept_title
            .as_mut()
            .and_then(|kept| kept.instead_of(title.as_deref()))
            .map(str::to_owned)
            .or(title);
        let pending_restore = self.places.take(pid, app_id.as_deref().unwrap_or_default());
        let restored_now = pending_restore.is_some();
        let in_scene = (!restored_now)
            .then(|| self.scene_place_on_map(pid, app_id.as_deref().unwrap_or_default()))
            .flatten();
        let may_focus = may_focus && in_scene.is_none_or(|came| came.is_users);
        if may_focus && !restored_now && owner.is_none() {
            // The user's own new window; one the AI opened leaves the chat panel the keyboard.
            self.release_on_demand_layer();
        }

        let kind = dialogs::kind_of(&surface);
        let focused_before = self.core.focused_window_id();
        let window_id = self.core.map_window_that(
            NewWindowSpec {
                app_id: app_id.unwrap_or_default(),
                title: title.unwrap_or_default(),
                initial_size: (640, 480),
                kind,
                parent_terminal_id: None,
            },
            may_focus && !restored_now,
            false,
        );
        self.note_window_owner(window_id, owner);
        let wants_fullscreen = self.fullscreen_on_map.remove(&surf_id);
        let sizing = dialogs::Sizing::on_map(
            kind,
            self.core.floats(window_id),
            restored_now || wants_fullscreen,
        );
        self.toplevels.insert(
            surf_id,
            TrackedToplevel {
                window_id,
                surface,
                pid,
                restored: restored_now,
                sizing,
                newcomer: (!self.core.floats(window_id) && !restored_now && !wants_fullscreen)
                    .then(|| newcomer::Newcomer::now(focused_before)),
                kept_title,
            },
        );
        self.note_size_limits(window_id);

        if let Some(restore) = pending_restore {
            self.restore_placement(window_id, &restore);
        } else {
            let _ = self.core.center_rule_floated_window(window_id);
            self.core.place_new_window(window_id);
            if let Some(place) = in_scene {
                self.settle_scene_window(window_id, place);
            } else {
                let opener = focused_before.filter(|_| may_focus);
                let _ = self.core.join_by_rules(window_id, opener);
            }
            if may_focus {
                self.core.focus_window(Some(window_id));
            }
        }
        if wants_fullscreen {
            let _ = self.core.set_fullscreen(window_id, true);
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
    /// back into its saved slot/tags. Used by the `XWayland` map path. `pid` is what the client
    /// says, `real_pid` what the X server knows; a scene goes by the second.
    ///
    /// Returns `(window_id, placed)`. When `placed` is `true` the saved focus has already been
    /// applied, or a scene put the window on its workspace; callers must not steal focus.
    pub(crate) fn map_window_with_pending_restore(
        &mut self,
        spec: NewWindowSpec,
        pid: Option<i32>,
        real_pid: Option<i32>,
        auto_focus: bool,
    ) -> (u64, bool) {
        let restore = self.places.take(pid, &spec.app_id);
        let restored = restore.is_some();
        let in_scene = (!restored)
            .then(|| self.scene_place_on_map(real_pid, &spec.app_id))
            .flatten();
        let opener = self.core.focused_window_id();
        let window_id = self.core.map_window_with_focus(
            spec,
            auto_focus && !restored && in_scene.is_none_or(|came| came.is_users),
        );
        if !restored && in_scene.is_none() {
            let opener = opener.filter(|_| auto_focus);
            let _ = self.core.join_by_rules(window_id, opener);
        }
        if let Some(restore) = restore {
            self.restore_placement(window_id, &restore);
        }
        if let Some(place) = in_scene {
            self.settle_scene_window(window_id, place);
        }
        (
            window_id,
            restored || in_scene.is_some_and(|came| !came.is_users),
        )
    }

    /// Puts a window back where it was before the reload.
    fn restore_placement(&mut self, window_id: u64, restore: &places::Place) {
        if let Some(rect) = restore.rect {
            self.core.restore_floating_place(window_id, rect);
        }
        self.core.set_tile_share(window_id, restore.share);
        self.core.apply_restored_window_placement(
            window_id,
            TagMask::from_raw(restore.tag_mask),
            restore.slot_index,
            restore.floating,
            restore.focused,
            self.places.focus_comes_back,
        );
        if restore.rect.is_none() {
            self.core.place_new_window(window_id);
        }
        if let Some(tab) = restore.tab {
            self.core.rejoin_group(window_id, tab);
        }
        if restore.fullscreen {
            self.core.restore_fullscreen(window_id);
        }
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
        let (mut title, app_id) = read_toplevel_metadata(surface);
        if let Some(tracked) = self.toplevels.get_mut(&surf_id)
            && let Some(kept) = &mut tracked.kept_title
        {
            match kept.instead_of(title.as_deref()) {
                Some(old) => title = Some(old.to_owned()),
                None => tracked.kept_title = None,
            }
        }
        let (changed, mut relayout) =
            self.core
                .update_window_metadata(window_id, title, app_id.clone());
        if !already_restored
            && let Some(ref aid) = app_id
            && let Some(restore) = self.places.take(None, aid)
        {
            if let Some(tracked) = self.toplevels.get_mut(&surf_id) {
                tracked.restored = true;
            }
            self.restore_placement(window_id, &restore);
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
        let _ = self.fullscreen_on_map.remove(&id);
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
        let began = self.within.begin();
        self.take_commit(surface);
        self.within.end("changes of windows", began);
    }
}

impl HeadlessWaylandState {
    fn take_commit(&mut self, surface: &WlSurface) {
        let surf_id = surface.id();
        debug!(surface_id = %surf_id, "wl_surface commit");
        // Before the buffers are ingested: a null buffer on a shown toplevel unmaps it, and
        // its last frame must still be there to become the closing snapshot.
        let unmapped_now = self.unmap_toplevel_on_null_buffer(surface);
        let was_drawn = self.shm_buffers.contains_key(&surf_id);
        self.ingest_surface_tree_buffers(surface);
        let is_drawn = self.shm_buffers.contains_key(&surf_id);
        self.popups.commit(surface);
        // The commit that unmapped a toplevel is not its next initial commit.
        if !unmapped_now && let Some(toplevel) = self.unmapped_toplevels.remove(&surf_id) {
            let began = self.within.begin();
            self.map_toplevel_on_initial_commit(toplevel);
            self.within.end("placing new windows", began);
        }
        self.newcomer_may_have_drawn(surface);
        self.note_window_commit(surface);
        self.note_resize_commit(surface);
        self.note_dialog_commit(surface);
        self.note_size_limits_commit(surface);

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
            self.focus_new_panel(&ls);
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
            // The bar was hidden by this commit; the next one without a buffer shows it again,
            // and waits for an answer.
            let hidden_now = was_drawn && !is_drawn;
            if (needs_configure || !is_drawn) && !hidden_now {
                ls.send_configure();
            }
            self.surface_dirty |= hidden_now;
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

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.request_fullscreen(&surface, true);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.request_fullscreen(&surface, false);
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.send_configure_if_mapped(&surface);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.send_configure_if_mapped(&surface);
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        self.toplevel_asks_for_drag(&surface, serial, DragRequest::Move);
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if let Some(edges) = trellis_pointer::Edges::from_xdg(edges.into()) {
            self.toplevel_asks_for_drag(&surface, serial, DragRequest::Resize(edges));
        }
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
        let geometry = self.place_popup(&surface, positioner);
        surface.with_pending_state(|state| {
            state.geometry = geometry;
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
        let geometry = self.place_popup(&surface, positioner);
        surface.with_pending_state(|state| {
            state.geometry = geometry;
        });
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let surf_id = surface.wl_surface().id();
        let _ = self.unmapped_toplevels.remove(&surf_id);
        let _ = self.fullscreen_on_map.remove(&surf_id);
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
        clipboard_list::record_surface(&surface);
        self.record_private_widget(&surface);
        debug!(%namespace, "registered wlr-layer-shell surface (awaiting initial commit)");
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        let had_keyboard = self.keyboard_surface().as_ref() == Some(surface.wl_surface());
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
    type KeyboardFocus = KeyboardFocus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.set_client_cursor(&image);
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
        let client = confirmation.ext_session_lock().client();
        if self.session_locked && !self.may_take_lock(client.as_ref()) {
            warn!("rejecting ext-session-lock-v1 lock request: not a lock program of Trellis");
            drop(confirmation);
            return;
        }
        self.end_drag();
        // Engage compositor-authoritative screen-lock Privacy Blackout BEFORE confirming lock.
        let _ = self.core.privacy_gate_mut().set_screen_locked(true);
        self.session_locked = true;
        self.tell_keeper(false);
        // The lock screen gets its full time lit, however long the idle time that led here.
        self.screen.restart_idle(Instant::now());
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
        // and clipboard focus off the desktop immediately before the lock surface maps. A held
        // shortcut (`hold_gesture`) ends with them: its keys go to the lock screen from here on.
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

/// The middle of an area, where the pointer is at first.
fn middle_of(width: u32, height: u32) -> (f64, f64) {
    (f64::from(width) * 0.5, f64::from(height) * 0.5)
}

/// The size in logical pixels, never empty.
fn logical_size(width: u32, height: u32, scale: u32) -> (u32, u32) {
    ((width / scale).max(1), (height / scale).max(1))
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
    /// What the parts of one round of the loop take.
    pub(crate) laps: Laps,
    /// What the bar was told last.
    said: Option<bar_state::Said>,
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
    /// Terminals opened for a command the user approved. A reload treats them as terminals
    /// whatever they call themselves: started again as applications they would run it again.
    command_terminals: std::collections::HashSet<u32>,
    /// The terminal and shell for those, if not the user's own (tests).
    command_programs: Option<(String, String)>,
    /// Session terminals that have mapped a window. Only these end their session when they
    /// exit; a terminal that never came up (e.g. a failed reattach) leaves the shell alive.
    terminal_mapped: std::collections::HashSet<u32>,
    /// Session terminals the launcher started, which are not our child processes.
    launched_terminals: std::collections::HashSet<u32>,
    /// Clients with a window whose command line was already looked at for a session.
    inspected_clients: std::collections::HashSet<i32>,
    /// Program run to end sessions (`shpool`; tests: a stand-in).
    shpool_program: PathBuf,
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
    /// Program that locks the session, and the power menu's state.
    locker_program: PathBuf,
    crash_guard: crash_guard::CrashGuard,
    layout_folder: layout_folder::LayoutFolder,
    power_menu: power_menu::PowerMenuLink,
    low_battery: low_battery::LowBatteryLink,
    /// The list of shortcuts, while it is open.
    key_sheet: key_sheet::KeySheetLink,
    /// The editor for zones, while it is open.
    zone_editor: Option<overlay_child::OverlayChild>,
    /// The clipboard list ([`clipboard_list`]).
    clipboard_list: clipboard_list::ClipboardListLink,
    power_press: power_press::ButtonLink,
    /// Tells logind whether the session is locked; live backends only.
    locked_hint: Option<LockedHint>,
}

/// A saved GUI app whose relaunch waits for the old instance (`old_pid`) to exit, or until
/// `deadline`, so single-instance apps (Firefox, Chromium) don't hand off to a dying process.
struct DeferredLaunch {
    saved: SavedGuiApp,
    old_pid: Option<i32>,
    place: places::PlaceId,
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
        let mut state =
            HeadlessWaylandState::new(&dh, config, phys_width, phys_height, output_scale)?;
        state.follow_keyboard_settings();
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
            command_terminals: std::collections::HashSet::new(),
            command_programs: None,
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
            launched_terminals: std::collections::HashSet::new(),
            inspected_clients: std::collections::HashSet::new(),
            shpool_program: PathBuf::from("shpool"),
            chat_panel: chat_panel::ChatPanelLink::default(),
            locker_program: PathBuf::from("trellis-shell"),
            crash_guard: crash_guard::CrashGuard::default(),
            layout_folder: layout_folder::LayoutFolder::default(),
            power_menu: power_menu::PowerMenuLink::default(),
            low_battery: low_battery::LowBatteryLink::default(),
            key_sheet: key_sheet::KeySheetLink::default(),
            zone_editor: None,
            clipboard_list: clipboard_list::ClipboardListLink::default(),
            power_press: power_press::ButtonLink::default(),
            locked_hint: None,
            laps: Laps::default(),
            said: None,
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

    /// Exports the current [`WmState`] snapshot, with each window's client process id and the
    /// shortcuts of the layouts.
    #[must_use]
    pub fn wm_state(&self) -> WmState {
        let mut wm = self.state.core.export_wm_state();
        for window in wm.windows.iter_mut().chain(&mut wm.hidden_tabs) {
            window.pid = self.pid_to_show(window.id);
        }
        wm.layout_keys = self.layout_keys();
        wm.scene_quiet = self.state.scene_windows.quiet;
        wm
    }

    /// The process of window `id`, if it is known.
    fn pid_to_show(&self, id: u64) -> Option<u32> {
        self.client_pid_for_window(id)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0)
    }

    /// [`Self::wm_state`] for the bar: a tiled window that has not drawn yet is not named as the
    /// focused one for as long as its neighbours wait for it. The bar would show the title of
    /// the unseen window of `wl-paste` at every paste.
    #[must_use]
    pub fn wm_state_for_bar(&self) -> WmState {
        let mut wm = self.wm_state();
        wm.focused_window_id = self.state.focus_to_show(wm.focused_window_id);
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
        self.state.note_press();
        if self.state.session_locked {
            // While locked no compositor keybind may run (no reload, logout, close, privacy
            // toggle, launcher…); keys fall through to the lock surface instead.
            return Ok(None);
        }
        if self.state.window_switch_gives_up(key) {
            self.display.flush_clients()?;
            return Ok(Some(ActionOutcome::RelayoutRequired));
        }
        if self.clipboard_list_takes_key(mods, key) {
            self.display.flush_clients()?;
            return Ok(Some(ActionOutcome::NoOp));
        }
        let Some(action) = self.state.shortcuts.table.resolve(mods, key) else {
            return Ok(None);
        };
        if action != CompositorAction::ToggleKeySheet {
            self.close_key_sheet();
        }
        if action != CompositorAction::EditZones {
            self.close_zone_editor();
        }
        if !matches!(action, CompositorAction::ClipboardList { .. }) {
            self.close_clipboard_list();
        }
        let moves_focus = action.moves_focus();
        let outcome = match action {
            CompositorAction::ShowDesktop => match self.state.show_desktop_tap(mods, key) {
                Some(outcome) => outcome,
                // The keyboard repeats the letter: taken, and nothing happens.
                None => return Ok(Some(ActionOutcome::NoOp)),
            },
            CompositorAction::Window(action) => self.state.run_window_action(action),
            action => self.state.core.execute_action(action),
        };
        // Privacy Blackout may have changed.
        self.state.report_guards();
        match outcome {
            ActionOutcome::RelayoutRequired => {
                if moves_focus && self.state.core.focused_window_id().is_some() {
                    self.state.release_on_demand_layer();
                }
                self.state.after_core_change();
                if moves_focus {
                    self.state.bring_pointer_to_focus();
                }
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
            ActionOutcome::ToggleWidgetsRequested => {
                self.spawn_shell("--toggle-widgets", WIDGETS_SHORTCUT);
            }
            ActionOutcome::LockSessionRequested => {
                self.spawn_screen_locker();
            }
            ActionOutcome::StayAwakeRequested(cmd) => {
                self.state.apply_stay_awake(cmd);
                self.state.surface_dirty = true;
            }
            ActionOutcome::NightLightRequested(cmd) => self.state.apply_night_light(cmd),
            ActionOutcome::PowerMenuRequested => self.open_power_menu(),
            ActionOutcome::ExitRequested => self.ask_to_log_out(),
            ActionOutcome::KeySheetRequested => self.toggle_key_sheet(),
            ActionOutcome::ZoneEditorRequested => self.toggle_zone_editor(),
            ActionOutcome::SceneRequested(ref id) => {
                self.state.scene_windows.asked = Some(id.clone());
            }
            ActionOutcome::AppRequested(ref asked) => self.state.app_asked = Some(asked.clone()),
            ActionOutcome::ClipboardListRequested { older } => self.clipboard_list_tap(older),
            ActionOutcome::ShellSignal("toggle_ai_console") => self.toggle_chat_panel(),
            ActionOutcome::ShellSignal("talk_to_ai") => self.talk_to_chat_panel(),
            ActionOutcome::ShellSignal("safe_mode") => {
                self.spawn_safe_shell();
            }
            ActionOutcome::PrivacyChanged(_)
            | ActionOutcome::ShellSignal(_)
            | ActionOutcome::ReloadRequested
            | ActionOutcome::NoOp => {}
        }
        self.display.flush_clients()?;
        Ok(Some(outcome))
    }

    /// Politely asks window `id` to close; `xdg_toplevel::close`, or
    /// `WM_DELETE_WINDOW` for an X11 window. Returns `false` if it has no such window.
    #[must_use]
    pub fn request_close(&self, id: u64) -> bool {
        self.state.ask_to_close(id)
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

        // Also those behind a tab.
        let matches_saved = |wid| -> bool {
            let app_id = self.state.core.window_app_id(wid);
            app_id.is_some_and(|app_id| saved_app_ids.contains(&app_id))
        };

        let wayland = self.state.toplevels.values().map(|t| t.window_id);
        let x11 = self.state.x11_windows.values().filter_map(|x| x.window_id);
        let targets: Vec<u64> = wayland
            .chain(x11)
            .filter(|&wid| matches_saved(wid))
            .collect();
        if targets.is_empty() {
            return;
        }
        let owners: Vec<(&str, i32)> = targets
            .iter()
            .filter_map(|&wid| {
                let app_id = self.state.core.window_app_id(wid)?;
                Some((
                    app_id,
                    self.client_pid_for_window(wid).filter(|pid| *pid > 0)?,
                ))
            })
            .collect();
        let whole = crate::persistence::quit_as_a_whole(&owners);
        let mut target_pids: Vec<i32> = owners.into_iter().map(|(_, pid)| pid).collect();
        target_pids.sort_unstable();
        target_pids.dedup();
        for pid in whole
            .iter()
            .filter_map(|&pid| rustix::process::Pid::from_raw(pid))
        {
            if let Err(err) = rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
                warn!(error = %err, "could not ask a browser to quit");
            }
        }
        for wid in targets {
            let pid = self.client_pid_for_window(wid);
            if !pid.is_some_and(|pid| whole.contains(&pid)) {
                let _ = self.request_close(wid);
            }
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
        // Windows behind a tab are not in `wm`, but must come back too.
        let in_order = self.state.core.windows_with_tabs();
        for (slot_index, summary) in in_order
            .into_iter()
            .filter_map(|id| self.state.core.window_summary(id))
            .enumerate()
        {
            let app_lower = summary.app_id.to_ascii_lowercase();
            if terminal_apps::is_own_window(&app_lower) {
                continue;
            }
            let Some(pid) = self.client_pid_for_window(summary.id) else {
                continue;
            };
            let core = &self.state.core;
            // Behind a shown desktop nobody has the focus; the one who had it gets it back.
            let focused = core.focus_to_restore() == Some(summary.id);
            // Its own choice: the layout is saved by itself.
            let own = core.window_placement(summary.id);
            let floating = own.is_some_and(|placed| placed.floating);
            let place = core.floating_place(summary.id);
            let share = core.tile_share(summary.id);
            let fullscreen = summary.fullscreen;
            let tab = core.saved_tab(summary.id);
            // A Trellis shpool session identifies a terminal regardless of its app_id.
            let owns_session =
                u32::try_from(pid).is_ok_and(|p| self.terminal_sessions.contains_key(&p));
            let ran_command = u32::try_from(pid).is_ok_and(|p| self.command_terminals.contains(&p));
            let in_app_scope = crate::autostart::unit::pid_in_trellis_app_scope(pid);
            let Some(kind) =
                crate::reload::saved_as(&app_lower, owns_session || ran_command, in_app_scope)
            else {
                continue;
            };
            if kind == crate::reload::SavedAs::Terminal {
                let session = u32::try_from(pid)
                    .ok()
                    .and_then(|p| self.terminal_sessions.get(&p).cloned())
                    .filter(|name| sessions_saved.insert(name.clone()));
                let cwd = resolve_client_cwd(pid);
                if session.is_some() || cwd.is_some() {
                    terminals.push(SavedTerminal {
                        title: session
                            .is_some()
                            .then(|| kept_title::to_keep(&summary.title))
                            .flatten(),
                        cwd: cwd.unwrap_or_else(|| PathBuf::from("/")),
                        tag_mask: summary.tag_mask,
                        focused,
                        slot_index,
                        session,
                        floating,
                        place,
                        fullscreen,
                        share,
                        tab,
                    });
                }
            } else if let Some(mut argv) = resolve_client_cmdline(pid) {
                if app_lower != terminal_apps::SAFE_SHELL_APP_ID {
                    argv = crate::reload_guard::relaunch_argv(argv);
                }
                apps.push(SavedGuiApp {
                    app_id: summary.app_id.clone(),
                    argv,
                    cwd: resolve_direct_cwd(pid),
                    slot_index,
                    tag_mask: summary.tag_mask,
                    floating,
                    place,
                    fullscreen,
                    share,
                    tab,
                    focused,
                    pid: Some(pid),
                });
            }
        }

        self.append_unmapped_restores(&mut terminals, &mut apps);
        let per_tag_layouts = self.state.core.primary_output_per_tag_layouts();
        let layout_memories = self.state.core.saved_layout_memories();
        let checkpoint = ReloadCheckpoint::new(
            selected_tags,
            layout,
            mfact,
            nmaster,
            user_blackout,
            privacy.clipboard_masked,
            terminals,
            apps,
            per_tag_layouts,
        );
        ReloadCheckpoint {
            layout_memories,
            ..checkpoint
        }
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
            .windows_with_tabs()
            .into_iter()
            .filter_map(|id| self.client_pid_for_window(id))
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
                .and_then(|p| self.state.places.of_process(p));
            let title = i32::try_from(pid)
                .ok()
                .and_then(|p| self.state.pending_titles.get(&p))
                .map(|kept| kept.title().to_owned());
            terminals.push(SavedTerminal {
                title,
                cwd: PathBuf::from("/"),
                tag_mask: restore.map_or(1, |r| r.tag_mask),
                focused: restore.is_some_and(|r| r.focused),
                slot_index: restore.map_or(next_slot, |r| r.slot_index),
                session: Some(session.clone()),
                floating: restore.is_some_and(|r| r.floating),
                place: restore.and_then(|r| r.rect),
                fullscreen: restore.is_some_and(|r| r.fullscreen),
                share: restore.map_or(1.0, |r| r.share),
                tab: restore.and_then(|r| r.tab),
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
    /// (their Wayland client is `Xwayland` itself, which must never be relaunched), so the X
    /// server says whose they are. Many programs, games above all, set no `_NET_WM_PID`.
    pub(crate) fn client_pid_for_window(&self, window_id: u64) -> Option<i32> {
        if let Some(tracked) = self
            .state
            .toplevels
            .values()
            .find(|t| t.window_id == window_id)
        {
            return tracked.pid;
        }
        self.state
            .x11_windows
            .values()
            .find(|x| x.window_id == Some(window_id))
            .and_then(crate::xwayland_bridge::TrackedX11Window::process)
    }

    /// Switches Privacy Blackout, or only the mask that follows one, on again.
    fn restore_privacy(&mut self, blackout: bool, clipboard_masked: bool) {
        let gate = self.state.core.privacy_gate_mut();
        if blackout {
            if !gate.is_active() {
                let _ = gate.toggle_user_hotkey();
            }
        } else if clipboard_masked && !gate.state().clipboard_masked {
            // The mask is what is left of a blackout.
            let _ = gate.toggle_user_hotkey();
            let _ = gate.toggle_user_hotkey();
        }
        self.state.report_guards();
    }

    /// Applies a [`ReloadCheckpoint`] captured moments before an in-session compositor reload:
    /// restores tag/layout state, re-engages Privacy Blackout fail-closed if it was active,
    /// and re-launches saved terminals and GUI apps in their exact pre-reload slots and tags.
    pub fn apply_reload_checkpoint(&mut self, ckpt: &ReloadCheckpoint) {
        self.restore_privacy(ckpt.user_privacy_blackout, ckpt.clipboard_masked);

        self.state.core.restore_output_view(
            TagMask::from_raw(ckpt.selected_tags),
            ckpt.layout,
            ckpt.mfact,
            ckpt.nmaster,
            &ckpt.per_tag_layouts,
        );
        self.state
            .core
            .expect_layout_memories(&ckpt.layout_memories);
        self.state.surface_dirty = true;
        self.state.places.clear();
        self.state.pending_titles.clear();
        self.state.places.focus_comes_back =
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
                if session.is_some() {
                    self.state.keep_title(pid_i32, saved.title.as_ref());
                }
                let place = places::Place {
                    slot_index: saved.slot_index,
                    tag_mask: saved.tag_mask,
                    floating: saved.floating,
                    rect: saved.place,
                    fullscreen: saved.fullscreen,
                    share: saved.share,
                    tab: saved.tab,
                    focused: saved.focused,
                };
                self.state.places.keep_for_process(place, pid_i32);
            }
        }

        let mut spawned_single_instance: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Long enough to cover waiting for old instances to exit plus a slow cold start.
        let app_expires = Instant::now() + Duration::from_secs(30);
        let launch_deadline = Instant::now() + RELAUNCH_MAX_WAIT;
        for saved in &ckpt.apps {
            let place = places::Place {
                slot_index: saved.slot_index,
                tag_mask: saved.tag_mask,
                floating: saved.floating,
                rect: saved.place,
                fullscreen: saved.fullscreen,
                share: saved.share,
                tab: saved.tab,
                focused: saved.focused,
            };
            let app_key = saved.app_id.trim().to_ascii_lowercase();
            let is_single_instance = matches!(
                app_key.as_str(),
                "firefox" | "firefox-esr" | "brave-browser" | "chromium" | "google-chrome"
            );
            let should_spawn = !is_single_instance || spawned_single_instance.insert(app_key);
            let mut relaunch = saved.clone();
            relaunch.argv = crate::persistence::normalize_relaunch_argv(relaunch.argv);
            // If the old instance reconnects instead of dying, its windows go back to their places.
            let app_id = &saved.app_id;
            let places = &mut self.state.places;
            let place = places.keep_for_app(place, saved.pid, app_id, app_expires);
            self.deferred_launches.push(DeferredLaunch {
                saved: relaunch,
                old_pid: saved.pid,
                place,
                spawn: should_spawn,
                deadline: launch_deadline,
            });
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
        match Command::new(&self.shpool_program)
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
    pub fn freeze_spawns(&mut self) {
        self.state.end_drag();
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
        let windows = self.state.toplevels.values();
        windows.filter_map(|window| window.pid).collect()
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
            // Resolved either way: the old PID must not keep a place, or a reused PID could
            // later be dropped into it.
            if !survived {
                self.state.places.is_now(launch.place, None);
            }
            if survived || !launch.spawn {
                continue;
            }
            if let Some(pid) = self.spawn_gui_app(&launch.saved) {
                if let Ok(pid_i32) = i32::try_from(pid) {
                    self.state.places.is_now(launch.place, Some(pid_i32));
                }
                self.relaunched_apps.insert(pid, launch.saved);
            }
        }
        self.deferred_launches = waiting;
    }

    /// Tells the user what they should know and nobody has told them.
    fn tell_news(&mut self) {
        self.tell_what_did_not_come_back();
        self.tell_unknown_layout();
    }

    /// After a reload: names the windows that are still missing when their time is up.
    fn tell_what_did_not_come_back(&mut self) {
        if self.spawns_frozen || !self.deferred_launches.is_empty() {
            return;
        }
        let missing = self.state.places.take_missing(Instant::now());
        if !missing.is_empty() {
            let missing = places::describe_missing(&missing);
            warn!(
                windows = missing,
                "windows that did not come back after the reload"
            );
            self.tell_session("Not back after the reload", &missing);
        }
    }

    fn spawn_gui_app(&mut self, saved: &SavedGuiApp) -> Option<u32> {
        if self.spawns_frozen {
            return None;
        }
        let bin = saved.argv.first()?;
        let runtime_dir = self.session_runtime_dir();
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
    /// (either tool missing from `PATH` or too old, logged once) `trellis-shell --launcher` in a
    /// terminal. It gets the same Wayland/X11 environment as terminals, plus
    /// `BEMENU_BACKEND=wayland`, and is reaped like every spawned child.
    /// With entries for the user's scenes, if there are any.
    pub fn spawn_launcher(&mut self) {
        if self.spawns_frozen {
            return;
        }
        let runtime_dir = self.session_runtime_dir();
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
            self.terminal_persistence,
            &crate::launcher::Tools {
                terminal: trellis_proto::terminals::usual(),
                on_path: &trellis_proto::programs::is_installed,
                knows: &crate::launcher::has_option,
            },
        );
        if let crate::launcher::LauncherKind::TerminalFallback { ref missing } = plan.kind
            && crate::launcher::first_fallback_warning()
        {
            warn!(
                ?missing,
                "Super+R: bemenu launcher unavailable; using trellis-shell --launcher in a terminal (needs bemenu for Wayland and j4-dmenu-desktop 3.2)"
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
        if self.terminal_persistence {
            cmd.env(
                crate::terminal_app::RUNNER_ENV,
                crate::terminal_app::RUNNER_PROGRAM,
            );
        }
        if let Some(dirs) = self.data_dirs_with_scenes() {
            cmd.env("XDG_DATA_DIRS", dirs);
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
        let runtime_dir = self.session_runtime_dir();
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
        let core = &self.state.core;
        for tracked in self.state.toplevels.values() {
            // Also one behind a tab.
            if core.window_app_id(tracked.window_id) == Some(NOTE_POPUP_APP_ID) {
                tracked.surface.send_close();
            }
        }
    }

    /// Opens the drawer of the user's widgets ([`DRAWER_SHORTCUT`]) with `trellis-shell --drawer`; a
    /// drawer that is open already closes.
    pub fn spawn_drawer(&mut self) {
        self.spawn_shell("--drawer", DRAWER_SHORTCUT);
    }

    /// Starts `trellis-shell` with `option`, because the user pressed `shortcut`.
    fn spawn_shell(&mut self, option: &str, shortcut: &str) {
        if self.spawns_frozen {
            return;
        }
        let runtime_dir = self.session_runtime_dir();
        let mut cmd = Command::new(&self.chat_panel_program);
        cmd.arg(option)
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
                info!(pid = child.id(), shortcut, option, "started trellis-shell");
                self.spawned_children.push(child);
            }
            Err(err) => {
                warn!(
                    error = %err,
                    shortcut, option, "failed to start trellis-shell"
                );
            }
        }
    }

    /// Spawns the PAM + `fprintd` `ext-session-lock-v1` locker (`Super+Shift+L`), falling back
    /// automatically to `trellis-safe-shell --lock` if `trellis-shell` fails to spawn.
    pub fn spawn_screen_locker(&mut self) {
        // Before the locker is up, or the first letters of the password end up in the panel's
        // message box.
        self.hide_chat_panel();
        if self.state.is_session_locked() {
            return;
        }
        // Even if a reload is about to happen: the next compositor locks then.
        self.state.want_lock();
        if self.spawns_frozen {
            return;
        }
        let locker = self.locker_program.clone();
        if !self.spawn_locker_binary(&locker) {
            warn!("falling back to trellis-safe-shell --lock after primary locker spawn failure");
            let _ = self.spawn_locker_binary(Path::new("trellis-safe-shell"));
        }
    }

    fn spawn_locker_binary(&mut self, bin: &Path) -> bool {
        let runtime_dir = self.session_runtime_dir();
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
                info!(pid = child.id(), locker = %bin.display(), "spawned session locker");
                self.state.guard.started_locker(child.id());
                self.spawned_children.push(child);
                true
            }
            Err(err) => {
                warn!(error = %err, locker = %bin.display(), "failed to launch session locker");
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
        let runtime_dir = self.session_runtime_dir();
        let look = trellis_proto::terminals::Look {
            app_id: Some("trellis-safe-shell"),
            title: Some("Trellis Safe Mode"),
            size: Some((760, 480)),
        };
        let terminal = trellis_proto::terminals::usual();
        let mut cmd = Command::new(terminal.program());
        cmd.args(terminal.run_args(look))
            .arg("trellis-safe-shell")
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

    /// `bin` with the environment of this compositor's clients and no standard streams.
    fn terminal_command(&self, bin: &str) -> Command {
        let runtime_dir = self.session_runtime_dir();
        let mut cmd = Command::new(bin);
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
        cmd
    }

    /// The folder of this session's Wayland socket: `$XDG_RUNTIME_DIR` of what runs in it.
    fn session_runtime_dir(&self) -> &Path {
        self.socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"))
    }

    /// See [`crate::shpool_config::attach_command`].
    fn attach_command(&self) -> Vec<String> {
        crate::shpool_config::attach_command(self.session_runtime_dir())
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
        for terminal in key_sheet::terminal_programs() {
            let bin = terminal.program();
            let supports = terminal.has_own_process();
            if session.is_some() && self.terminal_persistence && !supports {
                // Reattaching an existing session needs a terminal that can host it; a plain
                // terminal would neither show the shell nor track it (and orphan adoption would
                // open another one at every startup).
                continue;
            }
            let session_name = wanted_session.clone().filter(|_| supports);
            let mut cmd = self.terminal_command(bin);
            if let Some(ref name) = session_name {
                let attach = self.attach_command();
                cmd.args(crate::persistence::terminal_args_for_session(
                    &terminal, attach, name,
                ));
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
        self.chat_talk_key(xkb_keycode, state);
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

    /// Applies one movement of the mouse and flushes outgoing events.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn handle_pointer_motion(&mut self, motion: &PointerMotion) -> Result<(), HeadlessError> {
        self.state.handle_pointer_motion(motion);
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
    pub fn handle_pointer_axis(&mut self, scroll: &Scroll) -> Result<(), HeadlessError> {
        self.state.handle_pointer_axis(scroll);
        self.display.flush_clients()?;
        Ok(())
    }

    /// Ends with each child that has exited (`foot`, `trellis-launcher`), so that none stays as a
    /// zombie. Returns their process ids.
    fn reap_children(&mut self) -> Vec<u32> {
        let mut exited = Vec::new();
        self.spawned_children.retain_mut(|child| {
            let alive = matches!(child.try_wait(), Ok(None));
            if !alive {
                exited.push(child.id());
            }
            alive
        });
        exited
    }

    /// Accepts any pending Wayland client connections, dispatches incoming Wayland protocol
    /// requests, and flushes outgoing events back to clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if Wayland socket dispatch or flush fails.
    pub fn pump_once(&mut self) -> Result<(), HeadlessError> {
        let exited = self.reap_children();
        self.track_launched_terminals();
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
            self.state.guard.process_ended(pid);
            let _ = self.relaunched_apps.remove(&pid);
            let _ = self.command_terminals.remove(&pid);
            // A child that exited without mapping must not leave its restore slot behind for
            // a reused PID to fall into.
            if let Ok(pid_i32) = i32::try_from(pid) {
                self.state.places.process_ended(pid_i32);
                let _ = self.state.pending_titles.remove(&pid_i32);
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
        self.tell_news();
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
        self.laps.lap("own programs");
        let _ = self.display.dispatch_clients(&mut self.state)?;
        self.laps
            .lap_with("reading the programs", &mut self.state.within);
        self.state.tell_keeper(false);
        self.connect_clipboard_keeper();
        self.drop_copies_of_closed_programs();
        self.state.tick_layout_transaction(Instant::now());
        self.state.resolve_pending_unlock();
        self.tend_crash_guard(Instant::now());
        self.tend_layout_folder(Instant::now());
        if let Some(hint) = &mut self.locked_hint {
            hint.sync(self.state.is_session_locked(), Instant::now());
        }
        self.state.tick_drag(Instant::now());
        self.state.refresh_constraint();
        self.state.tick_look();
        self.sync_chat_panel();
        self.sync_power_menu();
        self.tend_low_battery(Instant::now());
        self.sync_overlays();
        self.sync_clipboard_list();
        self.take_layout_request();
        self.poll_stay_awake_trigger();
        self.state.tick_night_light();
        self.state.refresh_idle_inhibit();
        let idle_lock = self.state.tick_idle_notifications();
        if self.state.tick_screen_power() || idle_lock {
            self.spawn_screen_locker();
        }
        self.state.enforce_capture_policy();
        if self.capture_rendering == CaptureRendering::Cpu {
            self.state.fulfill_pending_captures_cpu();
        }
        self.check_bar_state();
        self.display.flush_clients()?;
        Ok(())
    }

    /// Keeps the `LockedHint` of the session on `bus` in step with the lock screen
    /// ([`crate::locked_hint`]). Only `--drm` calls this with the real logind; tests pass a
    /// stand-in's bus.
    pub fn enable_locked_hint(&mut self, bus: LogindBus) {
        self.locked_hint = Some(LockedHint::new(bus));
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
