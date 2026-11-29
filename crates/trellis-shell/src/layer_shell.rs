//! Native Wayland `wlr-layer-shell-v1` status bar surface backend using
//! `smithay-client-toolkit`.
//!
//! Anchors the Trellis status bar cleanly to the top or bottom edge of a Wayland output,
//! reserves its exclusive zone so tiled `xdg_toplevel` windows never slide underneath it,
//! and renders live theme-synced frames into a `wl_shm` shared-memory buffer whenever
//! `trellis-supervisor` pushes a configuration or state delta.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    registry_handlers,
};
use thiserror::Error;
use trellis_proto::config::BarEdge;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::bar::{TagVisual, tag_visual_state};
use crate::ipc_client::LiveShellState;
use crate::theme::ResolvedTheme;

/// Errors produced when connecting or dispatching the `wlr-layer-shell-v1` surface client.
#[derive(Debug, Error)]
pub enum LayerShellError {
    /// Failed to connect to a Wayland display socket.
    #[error("failed to connect to Wayland display: {0}")]
    Connect(String),

    /// Required Wayland global (`wl_compositor`, `wl_shm`, or `zwlr_layer_shell_v1`) missing.
    #[error("required Wayland global missing: {0}")]
    MissingGlobal(String),

    /// Wayland dispatch or flush error.
    #[error("Wayland event queue error: {0}")]
    Dispatch(String),

    /// Shared-memory pool creation error.
    #[error("failed creating wl_shm SlotPool: {0}")]
    ShmPool(String),
}

struct LayerBarState {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    shared: Arc<Mutex<LiveShellState>>,
    width: u32,
    height: u32,
    configured: bool,
    closed: bool,
    frames_committed: u64,
}

impl LayerBarState {
    fn draw(&mut self) {
        if !self.configured || self.width == 0 || self.height == 0 {
            return;
        }
        let Ok(stride) = i32::try_from(self.width.saturating_mul(4)) else {
            return;
        };
        let Ok(w_i32) = i32::try_from(self.width) else {
            return;
        };
        let Ok(h_i32) = i32::try_from(self.height) else {
            return;
        };

        let Ok((buffer, canvas)) = self.pool.create_buffer(
            w_i32,
            h_i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        let snapshot = self
            .shared
            .lock()
            .map_or_else(|_| trellis_proto::StateSnapshot::default(), |g| g.snapshot.clone());
        let theme = ResolvedTheme::from_config(&snapshot.config.theme);

        // Fill background (Wayland Argb8888 little-endian byte order: [B, G, R, A]).
        let bg = theme.background;
        let (pixels, _) = canvas.as_chunks_mut::<4>();
        for [b, g, r, a] in pixels {
            *b = bg.b();
            *g = bg.g();
            *r = bg.r();
            *a = bg.a();
        }

        // Paint 1..=9 tag indicators along the left edge.
        let default_out = trellis_proto::OutputState::default();
        let active_out = snapshot
            .wm
            .focused_output
            .as_deref()
            .and_then(|n| snapshot.wm.outputs.iter().find(|o| o.name == n))
            .or_else(|| snapshot.wm.outputs.first())
            .unwrap_or(&default_out);

        for tag in 1..=9_u8 {
            let color = match tag_visual_state(active_out, tag) {
                TagVisual::Selected => theme.accent,
                TagVisual::Urgent => theme.urgent,
                TagVisual::Occupied => theme.foreground,
                TagVisual::Empty => theme.muted,
            };
            let x0 = u32::from(tag.saturating_sub(1)).saturating_mul(24).saturating_add(8);
            paint_rect_bgra(canvas, self.width, self.height, x0, 4, 18, self.height.saturating_sub(8), color);
        }

        // Paint Privacy Blackout indicator pill on the right edge when active.
        if snapshot.privacy.active {
            let pill_w = 140_u32.min(self.width);
            let x0 = self.width.saturating_sub(pill_w.saturating_add(8));
            paint_rect_bgra(
                canvas,
                self.width,
                self.height,
                x0,
                3,
                pill_w,
                self.height.saturating_sub(6),
                theme.privacy_indicator,
            );
        }

        self.layer
            .wl_surface()
            .damage_buffer(0, 0, w_i32, h_i32);
        if buffer.attach_to(self.layer.wl_surface()).is_ok() {
            self.layer.commit();
            self.frames_committed = self.frames_committed.saturating_add(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_rect_bgra(
    canvas: &mut [u8],
    fb_w: u32,
    fb_h: u32,
    x0: u32,
    y0: u32,
    rect_w: u32,
    rect_h: u32,
    color: egui::Color32,
) {
    let x1 = x0.saturating_add(rect_w).min(fb_w);
    let y1 = y0.saturating_add(rect_h).min(fb_h);
    let Ok(w_usize) = usize::try_from(fb_w) else {
        return;
    };
    for y in y0..y1 {
        let Ok(uy) = usize::try_from(y) else {
            continue;
        };
        for x in x0..x1 {
            let Ok(ux) = usize::try_from(x) else {
                continue;
            };
            let idx = uy.saturating_mul(w_usize).saturating_add(ux).saturating_mul(4);
            if let Some([b, g, r, a]) = canvas.get_mut(idx..idx + 4) {
                *b = color.b();
                *g = color.g();
                *r = color.r();
                *a = color.a();
            }
        }
    }
}

impl CompositorHandler for LayerBarState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.draw();
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for LayerBarState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for LayerBarState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.draw();
    }
}

impl ShmHandler for LayerBarState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for LayerBarState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState];
}

delegate_compositor!(LayerBarState);
delegate_output!(LayerBarState);
delegate_shm!(LayerBarState);
delegate_layer!(LayerBarState);
delegate_registry!(LayerBarState);

/// Live Wayland `wlr-layer-shell-v1` status bar handle for `trellis-shell`.
pub struct LayerShellClient {
    queue: EventQueue<LayerBarState>,
    state: LayerBarState,
}

impl LayerShellClient {
    /// Connects to an explicit Wayland socket path (for isolated headless tests) or the
    /// ambient `WAYLAND_DISPLAY` environment variable, binds `zwlr_layer_shell_v1`, anchors
    /// the bar, and commits the initial configure request.
    ///
    /// # Errors
    /// Returns [`LayerShellError`] if the Wayland connection, required globals, or SHM pool
    /// cannot be initialized.
    pub fn connect(
        wayland_socket: Option<&Path>,
        shared: Arc<Mutex<LiveShellState>>,
    ) -> Result<Self, LayerShellError> {
        let conn = match wayland_socket {
            Some(path) => {
                let stream = UnixStream::connect(path)
                    .map_err(|e| LayerShellError::Connect(e.to_string()))?;
                Connection::from_socket(stream)
                    .map_err(|e| LayerShellError::Connect(e.to_string()))?
            }
            None => Connection::connect_to_env()
                .map_err(|e| LayerShellError::Connect(e.to_string()))?,
        };

        let (globals, queue) = registry_queue_init::<LayerBarState>(&conn)
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        let qh = queue.handle();

        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;
        let shm = Shm::bind(&globals, &qh)
            .map_err(|e| LayerShellError::MissingGlobal(e.to_string()))?;

        let (edge, bar_height) = shared.lock().map_or_else(
            |_| (BarEdge::Top, 28_u32),
            |g| (g.snapshot.config.bar.edge, u32::from(g.snapshot.config.bar.height_px)),
        );

        let surface = compositor.create_surface(&qh);
        let layer = layer_shell.create_layer_surface(
            &qh,
            surface,
            Layer::Top,
            Some("trellis-bar"),
            None,
        );
        let anchor = match edge {
            BarEdge::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            BarEdge::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        };
        layer.set_anchor(anchor);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, bar_height);
        layer.set_exclusive_zone(i32::try_from(bar_height).unwrap_or(28));
        layer.commit();

        let pool = SlotPool::new(1920 * 64 * 4, &shm)
            .map_err(|e| LayerShellError::ShmPool(e.to_string()))?;

        let state = LayerBarState {
            registry_state: RegistryState::new(&globals),
            output_state: OutputState::new(&globals, &qh),
            shm,
            pool,
            layer,
            shared,
            width: 0,
            height: bar_height,
            configured: false,
            closed: false,
            frames_committed: 0,
        };

        Ok(Self { queue, state })
    }

    /// Performs a Wayland roundtrip, dispatching compositor configures and committing frames.
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] on Wayland transport failure.
    pub fn roundtrip(&mut self) -> Result<(), LayerShellError> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        Ok(())
    }

    /// Re-renders and commits a fresh `wl_shm` status bar buffer from the latest shared
    /// [`LiveShellState`] snapshot (for example right after a live config hot-reload or
    /// Privacy Blackout toggle).
    ///
    /// # Errors
    /// Returns [`LayerShellError::Dispatch`] if flushing the Wayland connection fails.
    pub fn redraw_and_flush(&mut self) -> Result<(), LayerShellError> {
        self.state.draw();
        self.queue
            .flush()
            .map_err(|e| LayerShellError::Dispatch(e.to_string()))?;
        Ok(())
    }

    /// Returns whether the compositor has closed this layer surface.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.state.closed
    }

    /// Returns the number of `wl_shm` frames committed so far.
    #[must_use]
    pub const fn frames_committed(&self) -> u64 {
        self.state.frames_committed
    }
}
