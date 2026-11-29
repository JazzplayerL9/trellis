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
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle, Resource};
use smithay::utils::{Point, Serial, Size, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::shell::wlr_layer::{
    Layer, LayerSurface, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_decoration, delegate_xdg_shell,
};
use thiserror::Error;
use tracing::{debug, info};
use trellis_proto::{ProtoError, Rect, TrellisConfig, WmState};

use crate::rules::WindowKind;
use crate::workspace::{CompositorCore, NewWindowSpec};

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
    /// Virtual `HEADLESS-0` output handle kept alive for clients.
    _output: Output,
    output_size: (u32, u32),
    /// Maps Wayland surface object protocol IDs to tracked toplevels.
    toplevels: HashMap<u32, TrackedToplevel>,
    /// Tracks active `wlr-layer-shell` surfaces for verification.
    layer_surfaces: Vec<LayerSurface>,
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
            _output: output,
            output_size: (output_width, output_height),
            toplevels: HashMap::new(),
            layer_surfaces: Vec::new(),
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
        debug!(surface_id = surface.id().protocol_id(), "wl_surface commit");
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
        let bar_h = i32::from(self.core.export_wm_state().outputs.first().map_or(28_u16, |_| 28));
        let out_w = i32::try_from(self.output_size.0).unwrap_or(1920);
        debug!(%namespace, out_w, bar_h, "configuring wlr-layer-shell surface");
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((out_w, bar_h)));
        });
        surface.send_configure();
        self.layer_surfaces.push(surface);
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        self.layer_surfaces.retain(|s| s != &surface);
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

delegate_compositor!(HeadlessWaylandState);
delegate_shm!(HeadlessWaylandState);
delegate_seat!(HeadlessWaylandState);
delegate_output!(HeadlessWaylandState);
delegate_xdg_shell!(HeadlessWaylandState);
delegate_xdg_decoration!(HeadlessWaylandState);
delegate_layer_shell!(HeadlessWaylandState);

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
