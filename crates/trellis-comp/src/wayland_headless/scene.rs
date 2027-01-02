//! What is on screen, in paint order: the one list both render paths draw.
//!
//! [`HeadlessWaylandState::scene`] turns the presented layout, the committed buffers, the
//! `[theme]` look and the running animations into a list of [`SceneNode`]s, bottom to top.
//! The CPU path ([`HeadlessWaylandState::composite_shm_windows_only`]) draws the `wl_shm`
//! surfaces of each node; the GLES path (`gles_composite`) draws all of them. There used to be
//! one collector per buffer kind and path, which had drifted apart in stacking order (a
//! floating `dmabuf` window was drawn under the bar, a floating `wl_shm` one over it).
//!
//! Paint order: `background`/`bottom` layer surfaces, tiled windows on their way out, the
//! closed windows of a pending layout transaction, tiled windows, the outline of the place a
//! dragged tile goes to, floating windows on their way out, floating windows, the bar, X11 menus, `xdg_popup`s, `top`/`overlay` layer
//! surfaces. While the session is locked the scene is the lock surface and nothing else.
//!
//! A fullscreen window, on black, comes after the bar and the `top` surfaces that take no
//! keyboard; after it the floating windows that rose above it, then menus and the remaining
//! layer surfaces (see [`super::fullscreen`]).
//!
//! A window that covers the whole output is drawn plain: no corners, border or shadow.

use smithay::backend::allocator::Buffer as _;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::format::has_alpha;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Buffer as BufferCoord, Logical, Physical, Point, Rectangle, Size};
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_upward};
use smithay::wayland::viewporter::ViewportCachedState;
use trellis_proto::config::BarEdge;
use trellis_proto::{Rect, WindowSummary, WmState};

use super::behind::solid_parts;
use super::layout_txn::{ClosingSnapshot, SnapshotContent};
use super::private_windows::{black_out, is_left_out, is_private_widget};
use super::{
    CapturedShmBuffer, DmabufSurfacePlacement, HeadlessWaylandState, PixelSource,
    build_dmabuf_placement, clipboard_list, layer_shell, shm_physical_size_from_states,
    subsurface_loc, xdg_geometry_offset,
};
use crate::headless_render::Framebuffer;
use crate::look::motion::Pose;
use crate::look::paint::{BorderPaint, ShadowPaint, SurfacePaint};
use crate::look::shape::{RoundedRect, intersect, shrink};
use crate::look::tabs::strip_over;
use crate::look::{FrameState, WindowLook};
use crate::workspace::WindowSpot;

/// What a [`SceneNode`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// A layer-shell surface other than the bar.
    Layer,
    /// A window (or a closed window's last frame) fading out.
    Leaving,
    /// A closed window kept in its tile by a pending layout transaction.
    Ghost,
    /// A tiled window.
    Tiled,
    /// The outline of the place a dragged tile goes to; it has no surfaces.
    Landing,
    /// The tabs above the window of a group.
    Tabs,
    /// A floating window.
    Floating,
    /// The window that is fullscreen.
    Fullscreen,
    /// The Trellis bar.
    Bar,
    /// An X11 override-redirect menu or tooltip.
    X11Menu,
    /// An `xdg_popup`.
    Popup,
    /// The session lock surface.
    Lock,
}

/// Pixels of a [`SceneSurface`].
#[derive(Debug, Clone)]
pub enum SurfaceContent<'a> {
    /// A `wl_shm` frame.
    Shm(&'a CapturedShmBuffer),
    /// A GPU buffer.
    Dmabuf {
        /// The buffer.
        dmabuf: Dmabuf,
        /// The part of it to show, in buffer pixels (`None`: all of it).
        src: Option<Rectangle<f64, BufferCoord>>,
        /// Number of the commit that brought it.
        commit: u64,
    },
}

/// One client surface and where it goes.
#[derive(Debug, Clone)]
pub struct SceneSurface<'a> {
    /// Whose pixels they are: the GPU texture cache key.
    pub id: PixelSource,
    /// Its pixels.
    pub content: SurfaceContent<'a>,
    /// Where they go, physical pixels.
    pub dst: Rect,
    /// The parts of it nothing shines through, as far as its client said (see `behind`).
    pub solid: Vec<Rect>,
}

/// One window, menu or panel, ready to draw: backing, shadow, then surfaces, then border.
#[derive(Debug, Clone)]
pub struct SceneNode<'a> {
    /// What it is.
    pub kind: NodeKind,
    /// Core window id, for windows in the layout.
    pub window: Option<u64>,
    /// Black under a fullscreen window, physical pixels.
    pub backing: Option<Rect>,
    /// Shadow under it.
    pub shadow: Option<ShadowPaint>,
    /// Its surfaces, bottom to top.
    pub surfaces: Vec<SceneSurface<'a>>,
    /// Shape the surfaces are clipped to.
    pub clip: RoundedRect,
    /// Opacity of the surfaces (`0..=1`).
    pub alpha: f32,
    /// Border on top.
    pub border: Option<BorderPaint>,
    /// A picture of the screen shows black instead ([`trellis_proto::private_windows`]).
    pub private: bool,
}

/// How a window is to be drawn.
#[allow(clippy::struct_excessive_bools)] // independent facts, not a state
struct WindowDraw {
    kind: NodeKind,
    window: Option<u64>,
    /// Rectangle the layout gives it, logical pixels.
    rect: Rect,
    /// Where the running animation has it instead.
    pose: Option<Pose>,
    state: FrameState,
    floating: bool,
    /// No corners, border or shadow.
    plain: bool,
    /// On black: it is (or was, on its way out) fullscreen.
    backing: bool,
    /// See [`SceneNode::private`].
    private: bool,
}

/// `rect` in physical pixels.
pub(super) fn physical_rect(rect: Rect, scale: u32) -> Rect {
    let s = i32::try_from(scale).unwrap_or(i32::MAX);
    Rect {
        x: rect.x.saturating_mul(s),
        y: rect.y.saturating_mul(s),
        width: rect.width.saturating_mul(scale),
        height: rect.height.saturating_mul(scale),
    }
}

/// The nearest whole pixel (saturating).
#[allow(clippy::cast_possible_truncation)]
const fn nearest(v: f64) -> i32 {
    v.round() as i32
}

#[allow(clippy::cast_possible_truncation)]
const fn narrow(v: f64) -> f32 {
    v as f32
}

/// The rectangle between two corners, edges rounded to whole pixels.
fn from_edges(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
    let (x, y) = (nearest(x0), nearest(y0));
    Rect {
        x,
        y,
        width: u32::try_from(nearest(x1).saturating_sub(x)).unwrap_or(0),
        height: u32::try_from(nearest(y1).saturating_sub(y)).unwrap_or(0),
    }
}

/// A pose's rectangle in physical pixels.
fn pose_rect(pose: Pose, scale: u32) -> Rect {
    let s = f64::from(scale);
    from_edges(
        pose.x * s,
        pose.y * s,
        (pose.x + pose.w) * s,
        (pose.y + pose.h) * s,
    )
}

/// Moves and stretches `r` the way that takes `from` to `to`. Exact when they are equal.
fn remap(r: Rect, from: Rect, to: Rect) -> Rect {
    if from == to {
        return r;
    }
    let sx = f64::from(to.width) / f64::from(from.width.max(1));
    let sy = f64::from(to.height) / f64::from(from.height.max(1));
    let x = |v: f64| (v - f64::from(from.x)).mul_add(sx, f64::from(to.x));
    let y = |v: f64| (v - f64::from(from.y)).mul_add(sy, f64::from(to.y));
    from_edges(
        x(f64::from(r.x)),
        y(f64::from(r.y)),
        x(f64::from(r.x) + f64::from(r.width)),
        y(f64::from(r.y) + f64::from(r.height)),
    )
}

impl SceneSurface<'_> {
    fn from_dmabuf(id: ObjectId, placed: DmabufSurfacePlacement) -> Self {
        Self {
            solid: Vec::new(),
            id: PixelSource::Client(id),
            dst: Rect {
                x: placed.phys_x,
                y: placed.phys_y,
                width: placed.phys_w,
                height: placed.phys_h,
            },
            content: SurfaceContent::Dmabuf {
                dmabuf: placed.dmabuf,
                src: placed.src_rect,
                commit: placed.commit,
            },
        }
    }

    const fn is_shm(&self) -> bool {
        matches!(self.content, SurfaceContent::Shm(_))
    }
}

impl<'a> SceneNode<'a> {
    /// Surfaces drawn as they are inside `clip`: no look, no animation.
    fn bare(kind: NodeKind, surfaces: Vec<SceneSurface<'a>>, clip: Rect) -> Self {
        Self {
            kind,
            window: None,
            backing: None,
            shadow: None,
            surfaces,
            clip: RoundedRect::new(clip, 0),
            alpha: 1.0,
            border: None,
            private: false,
        }
    }

    /// `true` if it is drawn although it has no surfaces.
    #[must_use]
    pub fn is_outline(&self) -> bool {
        self.kind == NodeKind::Landing || (self.private && self.surfaces.is_empty())
    }

    /// `true` if any of its surfaces is a GPU buffer.
    #[must_use]
    pub fn needs_gpu(&self) -> bool {
        self.surfaces.iter().any(|s| !s.is_shm())
    }
}

impl HeadlessWaylandState {
    /// Everything to draw above the base frame, bottom to top. See the module docs.
    #[must_use]
    pub fn scene(&self) -> Vec<SceneNode<'_>> {
        if self.session_locked {
            // Fail closed: ONLY the lock client's surface may reach the screen.
            return self.lock_nodes();
        }
        let wm = self.presented_wm_state();
        let look = WindowLook::from_theme(&self.shown_theme(), self.output_scale.max(1));
        let cover = self.presented_cover();
        let is_cover = |w: &WindowSummary| cover == Some(w.id);
        let rose = |w: &WindowSummary| {
            cover.is_some() && !is_cover(w) && self.core.is_above_fullscreen(w.id)
        };
        let mut nodes = self.layer_nodes(false);
        self.leaving_nodes(&wm, &look, false, &mut nodes);
        self.ghost_nodes(&look, |id| cover != Some(id), &mut nodes);
        self.window_nodes(&wm, &look, |w| !w.floating && !is_cover(w), &mut nodes);
        let mut landing = self.landing_nodes(&look);
        if !self.moves_floating() {
            nodes.extend(self.landing_nodes_of_others(&look));
            nodes.append(&mut landing);
        }
        if cover.is_none() {
            self.leaving_nodes(&wm, &look, true, &mut nodes);
        }
        let below = |w: &WindowSummary| w.floating && !is_cover(w) && !rose(w);
        self.window_nodes(&wm, &look, below, &mut nodes);
        nodes.extend(landing);
        nodes.extend(self.bar_node());
        let mut layers = self.layer_nodes(true);
        if cover.is_some() {
            let under = self.layers_under_fullscreen();
            let (hidden, above) = layers.into_iter().partition(|node| {
                node.surfaces
                    .iter()
                    .any(|s| s.id.client().is_some_and(|id| under.contains(id)))
            });
            layers = above;
            nodes.extend::<Vec<_>>(hidden);
            self.ghost_nodes(&look, |id| cover == Some(id), &mut nodes);
            self.window_nodes(&wm, &look, is_cover, &mut nodes);
            self.leaving_nodes(&wm, &look, true, &mut nodes);
            self.window_nodes(&wm, &look, rose, &mut nodes);
        }
        self.x11_menu_nodes(&mut nodes);
        self.popup_nodes(&wm, &look.for_popup(), &mut nodes);
        nodes.extend(layers);
        nodes
    }

    /// [`Self::scene`] as screenshots, screen sharing and the AI get it: without the clipboard
    /// list, which shows a line of everything that was copied. Only the window that this
    /// compositor started for it is left out; no other program can hide something that way.
    /// Private windows are black: that something is there is no secret, and a hole would show
    /// what is behind it.
    #[must_use]
    pub fn capture_scene(&self) -> Vec<SceneNode<'_>> {
        let private: Vec<ObjectId> = self
            .layer_surfaces
            .iter()
            .filter(|surface| clipboard_list::is_the_list(surface) || is_left_out(surface))
            .map(|surface| surface.wl_surface().id())
            .collect();
        let mut nodes = self.scene();
        nodes.retain(|node| {
            !node
                .surfaces
                .iter()
                .any(|s| s.id.client().is_some_and(|id| private.contains(id)))
        });
        for node in nodes.iter_mut().filter(|node| node.private) {
            black_out(node);
        }
        nodes
    }

    /// `true` if a frame needs the GPU: some visible surface is a `dmabuf`.
    #[must_use]
    pub fn has_active_dmabuf_surfaces(&self) -> bool {
        self.scene().iter().any(SceneNode::needs_gpu)
    }

    /// The whole output, physical pixels.
    pub(super) fn output_rect_physical(&self) -> Rect {
        physical_rect(self.output_rect(), self.output_scale.max(1))
    }

    /// The buffers of `root`'s surface tree, `root` placed at logical `origin`.
    fn tree_surfaces(
        &self,
        root: &WlSurface,
        origin: Point<i32, Logical>,
    ) -> Vec<SceneSurface<'_>> {
        let scale = self.output_scale.max(1);
        let scale_i32 = i32::try_from(scale).unwrap_or(1);
        let mut out = Vec::new();
        with_surface_tree_upward(
            root,
            origin,
            |_surf, states, parent| TraversalAction::DoChildren(*parent + subsurface_loc(states)),
            |surf, states, parent| {
                let loc = *parent + subsurface_loc(states);
                let id = surf.id();
                if let Some(buf) = self.shm_for(&id) {
                    // Not `with_states` here: the tree walk already holds this lock.
                    let (width, height) = shm_physical_size_from_states(states, buf, scale);
                    let dst = Rect {
                        x: loc.x.saturating_mul(scale_i32),
                        y: loc.y.saturating_mul(scale_i32),
                        width,
                        height,
                    };
                    out.push(SceneSurface {
                        solid: solid_parts(states, loc, scale, dst, buf.opaque),
                        id: PixelSource::Client(id),
                        content: SurfaceContent::Shm(buf),
                        dst,
                    });
                } else if let Some(committed) = self.dmabuf_for(&id) {
                    let viewport = *states.cached_state.get::<ViewportCachedState>().current();
                    let placed = build_dmabuf_placement(committed, viewport, loc, scale, no_clip());
                    let whole = !has_alpha(placed.dmabuf.format().code);
                    let mut surface = SceneSurface::from_dmabuf(id, placed);
                    surface.solid = solid_parts(states, loc, scale, surface.dst, whole);
                    out.push(surface);
                }
            },
            |_surf, _states, _loc| true,
        );
        out
    }

    fn lock_nodes(&self) -> Vec<SceneNode<'_>> {
        // The newest `wl_shm` lock surface, and above it the newest GPU one.
        let newest = |has: &dyn Fn(&ObjectId) -> bool| {
            self.lock_surfaces
                .iter()
                .rev()
                .find(|ls| has(&ls.wl_surface().id()))
        };
        let shm = newest(&|id| self.shm_buffers.contains_key(id));
        let gpu = newest(&|id| self.dmabuf_buffers.contains_key(id));
        shm.into_iter()
            .chain(gpu)
            .map(|lock| {
                let id = lock.wl_surface().id();
                let mut surfaces = self.tree_surfaces(lock.wl_surface(), Point::from((0, 0)));
                surfaces.retain(|s| s.id == id);
                SceneNode::bare(NodeKind::Lock, surfaces, self.output_rect_physical())
            })
            .collect()
    }

    /// The place of a dragged window, or the one chosen for the next window: a tint, and the
    /// outline on top of it.
    fn landing_nodes(&self, look: &WindowLook) -> Vec<SceneNode<'_>> {
        let chosen = || {
            let covered = self.presented_cover().is_some();
            self.core.chosen_place().filter(|_| !covered)
        };
        let Some(place) = self.landing_place().or_else(chosen) else {
            return Vec::new();
        };
        let tint = self.outline_node(place, |rect, _| look.landing_tint(rect));
        let outline = self.outline_node(place, |rect, scale| look.landing(rect, scale));
        tint.into_iter().chain(outline).collect()
    }

    /// The same, fainter, for the tiles that make room for it.
    fn landing_nodes_of_others(&self, look: &WindowLook) -> Vec<SceneNode<'_>> {
        let paint = |rect, scale| look.landing_of_others(rect, scale);
        let places = self.places_of_others().into_iter();
        places
            .filter_map(|place| self.outline_node(place, paint))
            .collect()
    }

    fn outline_node(
        &self,
        place: Rect,
        paint: impl Fn(Rect, u32) -> Option<BorderPaint>,
    ) -> Option<SceneNode<'_>> {
        let scale = self.output_scale.max(1);
        let rect = physical_rect(place, scale);
        let mut node = SceneNode::bare(NodeKind::Landing, Vec::new(), rect);
        node.border = paint(rect, scale);
        node.border.is_some().then_some(node)
    }

    fn layer_nodes(&self, above: bool) -> Vec<SceneNode<'_>> {
        let widgets = self.layer_surfaces.iter().filter(|s| is_private_widget(s));
        let private: Vec<ObjectId> = widgets.map(|s| s.wl_surface().id()).collect();
        self.free_layer_placements(above)
            .into_iter()
            .map(|p| {
                let dst = Rect {
                    x: p.phys_x,
                    y: p.phys_y,
                    width: p.phys_w,
                    height: p.phys_h,
                };
                let is_private = private.contains(&p.surface_id);
                let surface = SceneSurface {
                    solid: Vec::new(),
                    id: PixelSource::Client(p.surface_id),
                    content: SurfaceContent::Shm(p.buffer),
                    dst,
                };
                let mut node = SceneNode::bare(NodeKind::Layer, vec![surface], dst);
                node.private = is_private;
                node
            })
            .collect()
    }

    fn bar_node(&self) -> Option<SceneNode<'_>> {
        let (id, buf) = self
            .layer_surfaces
            .iter()
            .rev()
            .filter(|ls| layer_shell::is_trellis_bar(ls))
            .find_map(|ls| {
                let id = ls.wl_surface().id();
                self.shm_buffers.get(&id).map(|b| (id, b))
            })?;
        let scale = (self.output_scale.max(1) / buf.buffer_scale.max(1)).max(1);
        let output = self.output_rect_physical();
        let height = buf.height.saturating_mul(scale);
        let y = match self.core.config().bar.edge {
            BarEdge::Top => 0,
            BarEdge::Bottom => i32::try_from(output.height.saturating_sub(height)).unwrap_or(0),
        };
        let surface = SceneSurface {
            solid: Vec::new(),
            id: PixelSource::Client(id),
            content: SurfaceContent::Shm(buf),
            dst: Rect {
                x: 0,
                y,
                width: buf.width.saturating_mul(scale),
                height,
            },
        };
        Some(SceneNode::bare(NodeKind::Bar, vec![surface], output))
    }

    /// Core window ids and root surfaces of all mapped windows: Wayland ones, then X11 ones.
    pub(super) fn window_roots(&self) -> Vec<(u64, WlSurface)> {
        let wayland = self
            .toplevels
            .values()
            .map(|t| (t.window_id, t.surface.wl_surface().clone()));
        let x11 = self
            .x11_windows
            .values()
            .filter_map(|x| Some((x.window_id?, x.surface.wl_surface()?)));
        wayland.chain(x11).collect()
    }

    /// The surfaces of window `id`, placed for a window whose frame is `rect`.
    pub(super) fn window_surfaces(&self, id: u64, rect: Rect) -> Vec<SceneSurface<'_>> {
        if let Some(tracked) = self.toplevels.values().find(|t| t.window_id == id) {
            let root = tracked.surface.wl_surface();
            let client = self.client_rect(root, rect);
            let origin = Point::<i32, Logical>::from((client.x, client.y));
            return self.tree_surfaces(root, origin - xdg_geometry_offset(&tracked.surface));
        }
        let rect = self.content_rect(rect);
        let origin = Point::<i32, Logical>::from((rect.x, rect.y));
        self.x11_windows
            .values()
            .find(|x| x.window_id == Some(id))
            .and_then(|x| x.surface.wl_surface())
            .map(|root| self.tree_surfaces(&root, origin))
            .unwrap_or_default()
    }

    fn window_nodes<'a>(
        &'a self,
        wm: &WmState,
        look: &WindowLook,
        wanted: impl Fn(&WindowSummary) -> bool,
        nodes: &mut Vec<SceneNode<'a>>,
    ) {
        let cover = self.presented_cover();
        let tags = self.core.shown_tags();
        for window in self.stacked(wm.windows.iter().collect()) {
            if !wanted(window) || (window.tag_mask & tags) == 0 {
                continue;
            }
            let state = if window.urgent {
                FrameState::Urgent
            } else if wm.focused_window_id == Some(window.id) {
                FrameState::Focused
            } else {
                FrameState::Unfocused
            };
            let draw = WindowDraw {
                kind: if cover == Some(window.id) {
                    NodeKind::Fullscreen
                } else if window.floating {
                    NodeKind::Floating
                } else {
                    NodeKind::Tiled
                },
                window: Some(window.id),
                rect: window.geometry,
                pose: self.motions.pose(window.id, window.geometry),
                state,
                floating: window.floating,
                plain: self.covers_output(window.geometry),
                backing: cover == Some(window.id),
                private: self.is_private(&window.app_id),
            };
            let surfaces = self.window_surfaces(window.id, window.geometry);
            let node = self.window_node(look, &draw, surfaces);
            let strip = node
                .as_ref()
                .and_then(|_| self.strip_node(window.id, &draw));
            nodes.extend(node);
            nodes.extend(strip);
        }
    }

    /// The tabs above window `window`, drawn as `draw`, if it is in a group. They move with it.
    fn strip_node(&self, window: u64, draw: &WindowDraw) -> Option<SceneNode<'_>> {
        if draw.plain {
            return None;
        }
        let (id, picture) = self.strip_above(window)?;
        let scale = self.output_scale.max(1);
        let layout = physical_rect(draw.rect, scale);
        let (rect, alpha) = draw
            .pose
            .map_or((layout, 1.0), |p| (pose_rect(p, scale), narrow(p.alpha)));
        let dst = remap(physical_rect(strip_over(draw.rect), scale), layout, rect);
        let surface = SceneSurface {
            solid: Vec::new(),
            id,
            content: SurfaceContent::Shm(picture),
            dst,
        };
        let mut node = SceneNode::bare(NodeKind::Tabs, vec![surface], dst);
        node.alpha = alpha;
        node.private = self.has_private_tab(window);
        Some(node)
    }

    /// Windows fading out: ones that left the visible tags, and closed ones.
    fn leaving_nodes<'a>(
        &'a self,
        wm: &WmState,
        look: &WindowLook,
        floating: bool,
        nodes: &mut Vec<SceneNode<'a>>,
    ) {
        let draw = |rect: Rect, pose: Pose, backing: bool, private: bool| WindowDraw {
            kind: NodeKind::Leaving,
            window: None,
            rect,
            pose: Some(pose),
            state: FrameState::Unfocused,
            floating,
            plain: self.covers_output(rect),
            backing,
            private,
        };
        for (id, rect, pose) in self.motions.leaving() {
            let Some(window) = wm.windows.iter().find(|w| w.id == id) else {
                continue;
            };
            if window.floating == floating {
                let surfaces = self.window_surfaces(id, rect);
                let draw = draw(
                    rect,
                    pose,
                    window.fullscreen,
                    self.is_private(&window.app_id),
                );
                let node = self.window_node(look, &draw, surfaces);
                let strip = node.as_ref().and_then(|_| self.strip_node(id, &draw));
                nodes.extend(node);
                nodes.extend(strip);
            }
        }
        for (snapshot, rect, pose) in self.motions.closing() {
            if snapshot.floating == floating {
                let surfaces = self.snapshot_surfaces(snapshot, rect);
                let draw = draw(rect, pose, false, snapshot.private);
                nodes.extend(self.window_node(look, &draw, surfaces));
            }
        }
    }

    /// Closed windows still in their tiles while a layout transaction is pending.
    fn ghost_nodes<'a>(
        &'a self,
        look: &WindowLook,
        wanted: impl Fn(u64) -> bool,
        nodes: &mut Vec<SceneNode<'a>>,
    ) {
        let cover = self.presented_cover();
        let tags = self.core.shown_tags();
        for ghost in self.layout_txn.ghosts() {
            if !wanted(ghost.id) || (ghost.tag_mask & tags) == 0 {
                continue;
            }
            let draw = WindowDraw {
                kind: NodeKind::Ghost,
                window: None,
                rect: ghost.rect,
                pose: self.motions.pose(ghost.id, ghost.rect),
                state: FrameState::Unfocused,
                floating: false,
                plain: self.covers_output(ghost.rect),
                backing: cover == Some(ghost.id),
                private: ghost.snapshot.private,
            };
            let surfaces = self.snapshot_surfaces(&ghost.snapshot, ghost.rect);
            nodes.extend(self.window_node(look, &draw, surfaces));
        }
    }

    fn snapshot_surfaces<'a>(
        &'a self,
        snapshot: &'a ClosingSnapshot,
        rect: Rect,
    ) -> Vec<SceneSurface<'a>> {
        let rect = self.content_rect(rect);
        let scale = self.output_scale.max(1);
        let scale_i32 = i32::try_from(scale).unwrap_or(1);
        snapshot
            .surfaces
            .iter()
            .map(|surface| {
                let loc = Point::<i32, Logical>::from((
                    rect.x.saturating_add(surface.offset.x),
                    rect.y.saturating_add(surface.offset.y),
                ));
                match &surface.content {
                    SnapshotContent::Shm {
                        buffer,
                        phys_w,
                        phys_h,
                    } => SceneSurface {
                        solid: Vec::new(),
                        id: PixelSource::Client(surface.id.clone()),
                        content: SurfaceContent::Shm(buffer),
                        dst: Rect {
                            x: loc.x.saturating_mul(scale_i32),
                            y: loc.y.saturating_mul(scale_i32),
                            width: *phys_w,
                            height: *phys_h,
                        },
                    },
                    SnapshotContent::Dmabuf {
                        committed,
                        viewport,
                    } => SceneSurface::from_dmabuf(
                        surface.id.clone(),
                        build_dmabuf_placement(committed, *viewport, loc, scale, no_clip()),
                    ),
                }
            })
            .collect()
    }

    /// Dresses a window's surfaces. `None` if it has none (nothing to put a border around).
    fn window_node<'a>(
        &self,
        look: &WindowLook,
        draw: &WindowDraw,
        mut surfaces: Vec<SceneSurface<'a>>,
    ) -> Option<SceneNode<'a>> {
        if surfaces.is_empty() {
            return None;
        }
        let scale = self.output_scale.max(1);
        let layout = physical_rect(draw.rect, scale);
        let (rect, alpha) = draw
            .pose
            .map_or((layout, 1.0), |p| (pose_rect(p, scale), narrow(p.alpha)));
        let border = (!draw.plain)
            .then(|| look.border(rect, draw.state, alpha))
            .flatten();
        if draw.pose.is_some() {
            // The content fills what the border leaves free, however far the window has moved.
            let from = physical_rect(self.content_rect(draw.rect), scale);
            let to = shrink(rect, border.as_ref().map_or(0, |b| b.thickness));
            for surface in &mut surfaces {
                surface.dst = remap(surface.dst, from, to);
            }
        }
        Some(SceneNode {
            kind: draw.kind,
            window: draw.window,
            backing: draw.backing.then_some(rect),
            shadow: (draw.floating && !draw.plain)
                .then(|| look.shadow(rect, alpha))
                .flatten(),
            surfaces,
            clip: if draw.plain {
                RoundedRect::new(rect, 0)
            } else {
                look.content_clip(rect, border.as_ref())
            },
            alpha,
            border,
            private: draw.private,
        })
    }

    fn x11_menu_nodes<'a>(&'a self, nodes: &mut Vec<SceneNode<'a>>) {
        if self.hides_x11_menus() {
            return;
        }
        let scale = self.output_scale.max(1);
        for x11 in self.x11_menus_from_back() {
            let Some(root) = x11.surface.wl_surface() else {
                continue;
            };
            let geo = x11.surface.geometry();
            let surfaces = self.tree_surfaces(&root, geo.loc);
            let clip = if surfaces.iter().all(SceneSurface::is_shm) {
                self.output_rect_physical()
            } else {
                let side = |v: i32| u32::try_from(v).unwrap_or(1).max(1);
                physical_rect(
                    Rect {
                        x: geo.loc.x,
                        y: geo.loc.y,
                        width: side(geo.size.w),
                        height: side(geo.size.h),
                    },
                    scale,
                )
            };
            if !surfaces.is_empty() {
                let mut node = SceneNode::bare(NodeKind::X11Menu, surfaces, clip);
                node.private = self.has_private_x11_window();
                nodes.push(node);
            }
        }
    }

    /// How far from its place the window at `spot` is drawn now: on its way there, or not yet resized.
    fn drawn_away_by(&self, wm: &WmState, spot: WindowSpot) -> Point<i32, Logical> {
        let shown = wm.windows.iter().find(|w| w.id == spot.id);
        let rect = shown.map_or(spot.geometry, |w| w.geometry);
        let pose = self.motions.pose(spot.id, rect);
        let at = pose.map_or_else(
            || Point::from((f64::from(rect.x), f64::from(rect.y))),
            |pose| Point::<f64, Logical>::from((pose.x, pose.y)),
        );
        at.to_i32_round() - Point::from((spot.geometry.x, spot.geometry.y))
    }

    /// Open menus, which move with their window. One whose surfaces all lie inside its window geometry draws no shadow of
    /// its own, so it gets ours and rounded corners; any other is drawn untouched.
    fn popup_nodes<'a>(&'a self, wm: &WmState, look: &WindowLook, nodes: &mut Vec<SceneNode<'a>>) {
        let scale = self.output_scale.max(1);
        for (root, origin, window) in self.visible_popups() {
            let origin = origin + self.drawn_away_by(wm, window);
            let surfaces = self.tree_surfaces(&root, origin);
            let mut node = SceneNode::bare(NodeKind::Popup, surfaces, self.output_rect_physical());
            node.private = self.is_of_private_program(&root);
            let geometry = self.popups.find_popup(&root).map(|p| p.geometry());
            let rect = geometry
                .and_then(|geo| {
                    let width = u32::try_from(geo.size.w).ok().filter(|w| *w > 0)?;
                    let height = u32::try_from(geo.size.h).ok().filter(|h| *h > 0)?;
                    let logical = Rect {
                        x: origin.x.saturating_add(geo.loc.x),
                        y: origin.y.saturating_add(geo.loc.y),
                        width,
                        height,
                    };
                    Some(physical_rect(logical, scale))
                })
                // A client that sets no window geometry means its whole surface.
                .or_else(|| {
                    let root = root.id();
                    node.surfaces.iter().find(|s| s.id == root).map(|s| s.dst)
                });
            let inside =
                |rect: Rect| move |s: &SceneSurface<'_>| intersect(s.dst, rect) == Some(s.dst);
            if let Some(rect) = rect
                && node.surfaces.iter().all(inside(rect))
            {
                node.shadow = look.shadow(rect, 1.0);
                node.clip = look.content_clip(rect, None);
            }
            nodes.push(node);
        }
    }

    /// Draws the scene's `wl_shm` surfaces and the pointer onto `fb` (physical resolution).
    pub fn composite_shm_overlays(&self, fb: &mut Framebuffer) {
        self.composite_shm_windows_only(fb);
        if !self.session_locked {
            let (cursor_x, cursor_y, cursor_scale) = self.physical_cursor_geometry();
            self.cursor_shape()
                .draw(fb, cursor_x, cursor_y, cursor_scale);
        }
    }

    /// Draws the scene's `wl_shm` surfaces onto `fb` without the pointer. Windows that only
    /// have GPU buffers are skipped (there are no pixels for the CPU to read).
    pub fn composite_shm_windows_only(&self, fb: &mut Framebuffer) {
        Self::composite_shm_nodes(self.scene(), fb);
    }

    /// Draws the `wl_shm` surfaces of `nodes` onto `fb`.
    pub(super) fn composite_shm_nodes(nodes: Vec<SceneNode<'_>>, fb: &mut Framebuffer) {
        for node in nodes {
            if !node.is_outline() && !node.surfaces.iter().any(SceneSurface::is_shm) {
                continue;
            }
            if let Some(backing) = node.backing {
                fb.draw_backing(backing, node.alpha);
            }
            if let Some(shadow) = &node.shadow {
                fb.draw_shadow(shadow);
            }
            for surface in &node.surfaces {
                if let SurfaceContent::Shm(buf) = surface.content {
                    fb.draw_surface(&SurfacePaint {
                        width: buf.width,
                        height: buf.height,
                        rgba: &buf.rgba,
                        dst: surface.dst,
                        clip: node.clip,
                        alpha: node.alpha,
                    });
                }
            }
            if let Some(border) = &node.border {
                fb.draw_border(border);
            }
        }
    }
}

/// `build_dmabuf_placement` wants a clip; scene nodes carry their own.
fn no_clip() -> Rectangle<i32, Physical> {
    Rectangle::from_size(Size::from((i32::MAX, i32::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn remap_is_exact_at_rest_and_follows_the_window() {
        let window = rect(10, 10, 100, 50);
        let child = rect(13, 17, 31, 7);
        assert_eq!(remap(child, window, window), child);
        // The window's own rectangle lands on the target.
        let half = rect(0, 5, 50, 25);
        assert_eq!(remap(window, window, half), half);
        assert_eq!(
            remap(rect(60, 35, 50, 25), window, half),
            rect(25, 18, 25, 12)
        );
        // Degenerate rectangles must not divide by zero.
        assert_eq!(remap(child, rect(0, 0, 0, 0), half).x, 650);
    }

    #[test]
    fn pose_rect_matches_the_layout_rectangle_at_rest() {
        let window = rect(-3, 7, 641, 480);
        for scale in 1..=4 {
            assert_eq!(
                pose_rect(Pose::rest(window), scale),
                physical_rect(window, scale)
            );
        }
    }
}
