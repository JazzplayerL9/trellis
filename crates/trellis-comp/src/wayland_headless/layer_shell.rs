//! Layer surfaces other than the Trellis bar ("free" layer surfaces): where they go, how
//! they are drawn, and their keyboard focus.
//!
//! Trellis's own bar (`trellis-shell --layer-shell`, namespace [`TRELLIS_BAR_NAMESPACE`]) keeps
//! its long-standing path in `wayland_headless.rs`: stretched across the output at the
//! configured `bar.edge`, drawn between tiled and floating windows. Every other
//! `zwlr_layer_surface_v1` (the `Super+R` `bemenu` menu, `fuzzel`, a notification daemon, a
//! third-party bar) is handled here:
//! - **Placement**: configured and positioned by [`crate::layer_geometry`] from its anchors,
//!   size, margins and exclusive zone, inside the area the other surfaces' zones leave free.
//! - **Drawing**: `wl_shm` content only. `background`/`bottom` surfaces are drawn under the
//!   windows, `top`/`overlay` above every window and popup (overlay above top, newest last).
//!   Nothing of them is drawn while the session is locked.
//! - **Keyboard**: the newest mapped (buffer attached) `top`/`overlay` surface asking for
//!   `exclusive` keyboard interactivity takes the keyboard from the focused window, which
//!   gets it back as soon as that surface unmaps or is destroyed. The window-management focus
//!   (`focused_window_id`, the `Super+N` note target) never moves. Compositor keybinds still
//!   run first. The session lock always wins.
//!   A surface whose content is a `dmabuf` is not drawn (above), so it never gets the
//!   keyboard either: an invisible surface holding it would look like a dead session.
//! - **On demand**: a `top`/`overlay` surface asking for `on_demand` gets the keyboard when it
//!   is clicked, and gives it up when a window is clicked, a focus chord is used or the user
//!   opens a window. It stays on screen meanwhile. Trellis's chat panel also gets it when it
//!   appears. An `exclusive` surface comes first and hands the keyboard back afterwards.
//! - **Pointer**: a free surface on `top`/`overlay` is hit-tested first, before popups, windows
//!   and the bar (its tag pills included), as it is drawn. Its input region is honored, so
//!   clicks next to a notification card, or anywhere on a display-only surface such as a
//!   tooltip, reach what is below. One on `bottom`/`background` (the desktop
//!   widgets) comes after the windows.
//!
//! ## Research notes (Rule #5)
//! - The protocol (`wlr-layer-shell-unstable-v1.xml` v4): "For the top and overlay layers, the
//!   seat will always give exclusive keyboard focus to the top-most layer which has keyboard
//!   interactivity set to exclusive"; for `bottom`/`background`, normal focus semantics may be
//!   used.
//! - sway (`sway/desktop/layer_shell.c`, MIT) and `dwl` (`dwl.c` `arrangelayers`, GPL;
//!   behavior only) both give exclusive focus on map, keep the previously focused window
//!   recorded, and refocus it when the layer unmaps; niri does the same.
//! - `on_demand` (behavior only): niri (`src/handlers/layer_shell.rs`,
//!   `layer_shell_on_demand_focus`), sway (`handle_map`) and Hyprland (`LayerSurface::onMap`)
//!   focus such a surface when it maps and when it is clicked, until something else is
//!   focused; an exclusive one still wins. Trellis differs in one point: when one maps, only
//!   its own chat panel gets the focus, because the user asked for that with a chord. Any
//!   other client could appear in the middle of typing.
//! - Hyprland, `KWin` and niri render `overlay` above fullscreen windows and `top` below them.
//!   Trellis does too, except for `top` surfaces that take the keyboard; see [`super::fullscreen`].

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size};
use smithay::wayland::compositor::{SurfaceAttributes, with_states};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceCachedState,
    LayerSurfaceData,
};
use smithay::wayland::viewporter::ViewportCachedState;
use trellis_proto::Rect;
use trellis_proto::chat_signal::{CHAT_PANEL_NAMESPACE, DRAWER_NAMESPACE};
use trellis_proto::conjure::WIDGET_NAMESPACE;

use super::private_windows::is_private_widget;
use super::{CapturedShmBuffer, FloatingShmPlacement, HeadlessWaylandState};
use crate::layer_geometry::{
    LayerAnchor, LayerMargins, LayerRequest, LayerZone, bounds_for, configure_size,
    exclusive_inset, position, usable_area,
};
use crate::workspace::OutputInsets;

/// Namespace of the Trellis status bar (`trellis-shell --layer-shell`), which keeps its own
/// bar-specific placement.
pub const TRELLIS_BAR_NAMESPACE: &str = "trellis-bar";

/// The namespace a layer surface was created with, kept in its surface data.
struct LayerNamespace(String);

/// Records `namespace` on `surface` (call from `new_layer_surface`).
pub(super) fn record_layer_namespace(surface: &LayerSurface, namespace: &str) {
    with_states(surface.wl_surface(), |states| {
        let _ = states.data_map.insert_if_missing_threadsafe(|| {
            std::sync::Mutex::new(LayerNamespace(namespace.to_owned()))
        });
    });
}

/// Whether `surface` is the Trellis bar (namespace [`TRELLIS_BAR_NAMESPACE`]).
pub(super) fn is_trellis_bar(surface: &LayerSurface) -> bool {
    has_namespace(surface, TRELLIS_BAR_NAMESPACE)
}

/// Whether `surface` says it is Trellis's own bar or one of its widgets.
pub(super) fn is_own_surface(surface: &LayerSurface) -> bool {
    is_trellis_bar(surface) || is_widget(surface)
}

/// Whether `surface` is a desktop widget.
pub(super) fn is_widget(surface: &LayerSurface) -> bool {
    has_namespace(surface, WIDGET_NAMESPACE) || is_private_widget(surface)
}

/// Whether `surface` was created with `namespace`.
pub(super) fn has_namespace(surface: &LayerSurface, namespace: &str) -> bool {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<std::sync::Mutex<LayerNamespace>>()
            .and_then(|ns| ns.lock().ok().map(|ns| ns.0 == namespace))
            .unwrap_or(false)
    })
}

/// The committed (current) layer state of `surface`.
pub(super) fn cached_state(surface: &LayerSurface) -> LayerSurfaceCachedState {
    with_states(surface.wl_surface(), |states| {
        *states
            .cached_state
            .get::<LayerSurfaceCachedState>()
            .current()
    })
}

/// [`LayerRequest`] for the pure geometry functions.
fn layer_request(state: &LayerSurfaceCachedState) -> LayerRequest {
    LayerRequest {
        anchor: LayerAnchor {
            top: state.anchor.contains(Anchor::TOP),
            bottom: state.anchor.contains(Anchor::BOTTOM),
            left: state.anchor.contains(Anchor::LEFT),
            right: state.anchor.contains(Anchor::RIGHT),
        },
        size: (
            u32::try_from(state.size.w).unwrap_or(0),
            u32::try_from(state.size.h).unwrap_or(0),
        ),
        margins: LayerMargins {
            top: state.margin.top,
            right: state.margin.right,
            bottom: state.margin.bottom,
            left: state.margin.left,
        },
        zone: match state.exclusive_zone {
            ExclusiveZone::Exclusive(px) => LayerZone::Exclusive(px),
            ExclusiveZone::Neutral => LayerZone::Neutral,
            ExclusiveZone::DontCare => LayerZone::DontCare,
        },
    }
}

/// Edge space reserved by `surface`'s exclusive zone.
pub(super) fn surface_inset(surface: &LayerSurface) -> OutputInsets {
    let req = layer_request(&cached_state(surface));
    exclusive_inset(req.anchor, req.zone)
}

/// Whether `surface` has been sent its first `configure` (after its initial commit).
fn initial_configure_sent(surface: &LayerSurface) -> bool {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<LayerSurfaceData>()
            .and_then(|attrs| attrs.lock().ok().map(|a| a.initial_configure_sent))
            .unwrap_or(false)
    })
}

/// Marks a surface about which [`HeadlessWaylandState::warn_about_undrawn_grabbers`] warned.
struct UndrawnWarned;

/// Whether `state` asks for the keyboard on a layer that may take it.
fn wants_keyboard(state: &LayerSurfaceCachedState) -> bool {
    above_windows(state.layer) && state.keyboard_interactivity == KeyboardInteractivity::Exclusive
}

/// Whether `layer` is drawn above the windows.
pub(super) const fn above_windows(layer: Layer) -> bool {
    matches!(layer, Layer::Top | Layer::Overlay)
}

/// Whether `surface` goes below a fullscreen window: on `top`, and it takes no keyboard.
fn yields_to_fullscreen(surface: &LayerSurface) -> bool {
    let state = cached_state(surface);
    state.layer == Layer::Top && state.keyboard_interactivity == KeyboardInteractivity::None
}

/// Logical size of a committed `wl_shm` buffer: its viewport destination, else buffer size
/// divided by its buffer scale.
fn logical_shm_size(surface: &WlSurface, buf: &CapturedShmBuffer) -> (u32, u32) {
    let viewport = with_states(surface, |states| {
        *states.cached_state.get::<ViewportCachedState>().current()
    });
    if let Some(dst) = viewport.size()
        && dst.w > 0
        && dst.h > 0
    {
        return (
            u32::try_from(dst.w).unwrap_or(1),
            u32::try_from(dst.h).unwrap_or(1),
        );
    }
    let scale = buf.buffer_scale.max(1);
    ((buf.width / scale).max(1), (buf.height / scale).max(1))
}

/// Whether surface-local `point` is inside `surface`'s committed input region (no region set
/// means the whole surface). Tooltips set an empty one so clicks pass through.
fn accepts_input(surface: &LayerSurface, point: Point<f64, Logical>) -> bool {
    with_states(surface.wl_surface(), |states| {
        states
            .cached_state
            .get::<SurfaceAttributes>()
            .current()
            .input_region
            .as_ref()
            .is_none_or(|region| region.contains(point.to_i32_floor()))
    })
}

impl HeadlessWaylandState {
    /// The output as a logical rectangle at the origin.
    pub(super) const fn output_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.output_size.0,
            height: self.output_size.1,
        }
    }

    /// Sum of the exclusive zones of every layer surface except `skip`.
    fn layer_insets_except(&self, skip: Option<&ObjectId>) -> OutputInsets {
        self.layer_surfaces
            .iter()
            .filter(|ls| skip != Some(&ls.wl_surface().id()))
            .map(surface_inset)
            .fold(OutputInsets::default(), |acc, i| OutputInsets {
                top: acc.top.saturating_add(i.top),
                bottom: acc.bottom.saturating_add(i.bottom),
                left: acc.left.saturating_add(i.left),
                right: acc.right.saturating_add(i.right),
            })
    }

    /// The rectangle `surface` is laid out in (see [`bounds_for`]).
    fn free_layer_bounds(&self, surface: &LayerSurface, req: &LayerRequest) -> Rect {
        let output = self.output_rect();
        let usable = usable_area(
            output,
            self.layer_insets_except(Some(&surface.wl_surface().id())),
        );
        bounds_for(req.zone, output, usable)
    }

    /// Sends `surface` a `configure` with the size [`configure_size`] gives it, if that differs
    /// from what it was last sent (or it has had none yet).
    pub(super) fn configure_free_layer(&self, surface: &LayerSurface) {
        let req = layer_request(&cached_state(surface));
        let bounds = self.free_layer_bounds(surface, &req);
        let (w, h) = configure_size(&req, bounds);
        let target = Size::from((
            i32::try_from(w).unwrap_or(i32::MAX),
            i32::try_from(h).unwrap_or(i32::MAX),
        ));
        let changed = surface.with_pending_state(|s| {
            let changed = s.size != Some(target);
            s.size = Some(target);
            changed
        });
        if changed || !initial_configure_sent(surface) {
            surface.send_configure();
        }
    }

    /// [`Self::configure_free_layer`], but only for a surface that already had its initial
    /// commit: a `configure` before that would break the protocol's initial handshake.
    pub(super) fn reconfigure_free_layer(&self, surface: &LayerSurface) {
        if initial_configure_sent(surface) {
            self.configure_free_layer(surface);
        }
    }

    /// Logical on-screen rectangle of a free layer surface's committed `wl_shm` buffer.
    pub(super) fn free_layer_rect(&self, surface: &LayerSurface, buf: &CapturedShmBuffer) -> Rect {
        let req = layer_request(&cached_state(surface));
        let bounds = self.free_layer_bounds(surface, &req);
        position(&req, logical_shm_size(surface.wl_surface(), buf), bounds)
    }

    /// Mapped free layer surfaces on the requested side of the windows, in paint order
    /// (background before bottom, top before overlay, older before newer).
    ///
    /// On `overlay` two surfaces come after the others, whenever those were made: the chat
    /// panel, which moves there while a proposal waits for the user's decision, so that nothing
    /// can cover what the user is about to approve; and above it only a surface that holds the
    /// keyboard exclusively (a menu), because then the panel gets no keys. Both painting and
    /// the pointer use this order. A client is known by its namespace alone, so another program
    /// that calls itself the chat panel gets the same place.
    ///
    /// A widget, whose looks an AI wrote, comes before everything else on its layer. While the
    /// output shows only its wallpaper the widgets are left out (see `show_desktop`).
    fn free_layers_in_paint_order(
        &self,
        above: bool,
    ) -> Vec<(&LayerSurface, &CapturedShmBuffer, Layer)> {
        let mut found: Vec<(&LayerSurface, &CapturedShmBuffer, Layer)> = self
            .layer_surfaces
            .iter()
            .filter(|ls| !is_trellis_bar(ls) && !self.is_hidden_widget(ls))
            .filter_map(|ls| {
                let layer = cached_state(ls).layer;
                let buf = self.shm_for(&ls.wl_surface().id())?;
                (above_windows(layer) == above).then_some((ls, buf, layer))
            })
            .collect();
        let rank = |layer: Layer| match layer {
            Layer::Background => 0_u8,
            Layer::Bottom => 1,
            Layer::Top => 2,
            Layer::Overlay => 3,
        };
        let menu = self.exclusive_keyboard_layer();
        let raised = |ls: &LayerSurface, layer: Layer| match layer {
            _ if is_widget(ls) => 0_u8,
            Layer::Overlay if menu.as_ref() == Some(ls.wl_surface()) => 3,
            Layer::Overlay if has_namespace(ls, CHAT_PANEL_NAMESPACE) => 2,
            _ => 1,
        };
        // Stable: other surfaces on the same layer keep creation order.
        found.sort_by_key(|(ls, _, layer)| (rank(*layer), raised(ls, *layer)));
        found
    }

    /// The free layer surfaces that a fullscreen window covers although they are above the others.
    pub(super) fn layers_under_fullscreen(&self) -> Vec<ObjectId> {
        self.layer_surfaces
            .iter()
            .filter(|ls| yields_to_fullscreen(ls))
            .map(|ls| ls.wl_surface().id())
            .collect()
    }

    /// GPU-pass placements of the free layer surfaces above (`above = true`) or below the
    /// windows. Empty while the session is locked.
    pub(super) fn free_layer_placements(&self, above: bool) -> Vec<FloatingShmPlacement<'_>> {
        if self.session_locked {
            return Vec::new();
        }
        let out_scale = self.output_scale.max(1);
        let scale_i32 = i32::try_from(out_scale).unwrap_or(1);
        self.free_layers_in_paint_order(above)
            .into_iter()
            .map(|(ls, buf, _)| {
                let rect = self.free_layer_rect(ls, buf);
                let phys_x = rect.x.saturating_mul(scale_i32);
                let phys_y = rect.y.saturating_mul(scale_i32);
                let phys_w = rect.width.saturating_mul(out_scale);
                let phys_h = rect.height.saturating_mul(out_scale);
                FloatingShmPlacement {
                    surface_id: ls.wl_surface().id(),
                    buffer: buf,
                    phys_x,
                    phys_y,
                    phys_w,
                    phys_h,
                    clip_rect: Rectangle::<i32, Physical>::new(
                        Point::from((phys_x, phys_y)),
                        Size::from((
                            i32::try_from(phys_w).unwrap_or(i32::MAX),
                            i32::try_from(phys_h).unwrap_or(i32::MAX),
                        )),
                    ),
                }
            })
            .collect()
    }

    /// Logs, once per surface, that a layer surface asking for the keyboard does not get it
    /// because its `dmabuf` content is not drawn.
    fn warn_about_undrawn_grabbers(&self) {
        for ls in &self.layer_surfaces {
            let surface = ls.wl_surface();
            if self.dmabuf_buffers.contains_key(&surface.id())
                && above_windows(cached_state(ls).layer)
                && cached_state(ls).keyboard_interactivity != KeyboardInteractivity::None
                && with_states(surface, |states| {
                    states
                        .data_map
                        .insert_if_missing_threadsafe(|| UndrawnWarned)
                })
            {
                tracing::warn!(
                    "a layer surface asks for the keyboard but shows a dmabuf, which Trellis \
                     does not draw on layer surfaces; not giving it the keyboard"
                );
            }
        }
    }

    /// The surface that holds exclusive keyboard focus: the newest free layer surface that is
    /// drawn (has a `wl_shm` buffer) on `overlay` (else `top`) with `exclusive` keyboard
    /// interactivity. One that is overdue to close does not count, so a hung client cannot keep
    /// the keyboard.
    pub(super) fn exclusive_keyboard_layer(&self) -> Option<WlSurface> {
        let mapped = |ls: &&LayerSurface| {
            let id = ls.wl_surface().id();
            Some(&id) != self.overdue_layer.as_ref() && self.shm_buffers.contains_key(&id)
        };
        [Layer::Overlay, Layer::Top].into_iter().find_map(|wanted| {
            self.layer_surfaces
                .iter()
                .rev()
                .filter(mapped)
                .find(|ls| {
                    let state = cached_state(ls);
                    state.layer == wanted && wants_keyboard(&state)
                })
                .map(|ls| ls.wl_surface().clone())
        })
    }

    /// The layer surface that has the keyboard: the exclusive one, else the `on_demand` one the
    /// user last chose, as long as it is on screen.
    pub(super) fn keyboard_layer(&self) -> Option<WlSurface> {
        self.exclusive_keyboard_layer().or_else(|| {
            self.on_demand_layer
                .clone()
                .filter(|s| self.is_on_demand(s))
        })
    }

    /// Whether `surface` is a drawn `on_demand` layer surface that may have the keyboard.
    fn is_on_demand(&self, surface: &WlSurface) -> bool {
        let id = surface.id();
        Some(&id) != self.overdue_layer.as_ref()
            && self.shm_buffers.contains_key(&id)
            && self
                .layer_surfaces
                .iter()
                .find(|ls| ls.wl_surface() == surface)
                .map(cached_state)
                .is_some_and(|state| {
                    matches!(state.layer, Layer::Top | Layer::Overlay)
                        && state.keyboard_interactivity == KeyboardInteractivity::OnDemand
                })
    }

    /// Gives `surface` the keyboard if it is an `on_demand` layer surface.
    pub(super) fn focus_on_demand_layer(&mut self, surface: &WlSurface) {
        if self.is_on_demand(surface) {
            self.on_demand_layer = Some(surface.clone());
            self.sync_keyboard_focus();
        }
    }

    /// Lets the focused window have the keyboard instead of an `on_demand` layer surface.
    /// Returns whether one had it; the caller then syncs the focus.
    pub(crate) fn release_on_demand_layer(&mut self) -> bool {
        self.on_demand_layer.take().is_some()
    }

    /// Focuses the chat panel or the drawer when it appears (its first commit with content).
    pub(super) fn focus_new_panel(&mut self, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        let name = [CHAT_PANEL_NAMESPACE, DRAWER_NAMESPACE]
            .into_iter()
            .find(|name| has_namespace(layer, name));
        // One entry each: with both open, neither may take the keyboard back at every frame.
        if let Some(name) = name
            && self.seen_panels.get(name) != Some(&surface.id())
            && self.is_on_demand(surface)
        {
            self.seen_panels.insert(name, surface.id());
            self.on_demand_layer = Some(surface.clone());
        }
    }

    /// Re-syncs keyboard focus if the layer surface that has the keyboard changed (one just
    /// mapped, unmapped, or changed its interactivity).
    pub(super) fn refresh_exclusive_layer_focus(&mut self) {
        if self.session_locked {
            return;
        }
        self.warn_about_undrawn_grabbers();
        let wanted = self.keyboard_layer();
        let current = self.keyboard_surface();
        let holds = |s: &Option<WlSurface>| {
            s.as_ref()
                .is_some_and(|s| self.layer_surfaces.iter().any(|ls| ls.wl_surface() == s))
        };
        if wanted != current && (wanted.is_some() || holds(&current)) {
            self.sync_keyboard_focus();
        }
    }

    /// The free layer surface above (`above = true`) or below the windows under logical point
    /// `(px, py)`, topmost first, with its surface origin.
    pub(super) fn free_layer_under_pointer(
        &self,
        px: f64,
        py: f64,
        above: bool,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let covered = above && self.fullscreen_cover().is_some();
        self.free_layers_in_paint_order(above)
            .into_iter()
            .rev()
            .filter(|(ls, ..)| !(covered && yields_to_fullscreen(ls)))
            .find_map(|(ls, buf, _)| {
                let r = self.free_layer_rect(ls, buf);
                let (x0, y0) = (f64::from(r.x), f64::from(r.y));
                let inside = px >= x0
                    && py >= y0
                    && px < x0 + f64::from(r.width)
                    && py < y0 + f64::from(r.height);
                (inside && accepts_input(ls, Point::from((px - x0, py - y0))))
                    .then(|| (ls.wl_surface().clone(), Point::from((x0, y0))))
            })
    }

    /// The newest Trellis bar layer surface.
    pub(super) fn trellis_bar_layer(&self) -> Option<&LayerSurface> {
        self.layer_surfaces
            .iter()
            .rev()
            .find(|ls| is_trellis_bar(ls))
    }
}
