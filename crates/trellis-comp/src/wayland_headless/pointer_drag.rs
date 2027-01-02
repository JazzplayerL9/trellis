//! Moving and resizing windows with the mouse.
//!
//! A drag starts in one of two ways:
//! - **Super** and a button on any window: left moves, right resizes at the nearest corner or
//!   edge. The client never sees that click.
//! - The client asks, for a press it just got: `xdg_toplevel.move`/`resize`, or
//!   `_NET_WM_MOVERESIZE` from an X11 window. Only for floating windows, which all are in the
//!   floating layout ([`crate::CompositorCore::floats`]); a tiled one is where
//!   the layout puts it, so its request is ignored, which the protocol allows.
//!
//! | | left | right |
//! | :-- | :-- | :-- |
//! | floating | moves, sticking to the edges of the free area; onto tabs: becomes one | resizes |
//! | tiled | swaps places with the tile the pointer enters; in a layout that remembers, lands where it is let go of | moves the borders at the nearest corner or edge |
//!
//! Tiles stay tiles: `dwl` would make a dragged tile float, which takes it out of the layout by
//! accident; sway swaps, as here. A fullscreen window is never dragged. While a tile is dragged,
//! an outline shows the place it has if the button is let go of now; it starts once the pointer
//! has moved [`LIFT_PX`], so that a click changes nothing. Groups and their tabs: `tabs`.
//!
//! # While it lasts
//! No client has the pointer, and other buttons do nothing. The drag ends when the button that
//! started it is released, and on the session lock, the start of Privacy Blackout, a reload, a
//! VT switch and an output change. It also ends as soon as its window is closed, hidden,
//! fullscreen, or changed between tiled and floating: that is checked before every step rather
//! than reported by whoever caused it.
//!
//! # Resizing a floating window
//! A Wayland client needs a moment to draw at a new size. Its frame therefore follows the size
//! it *commits*, not the one it was asked for, and the edges that are not dragged stay where
//! they are: resizing from the left or top never makes the right or bottom edge jump. One
//! configure is on its way at a time, so a slow client is not flooded; one that does not answer
//! within the time a layout transaction waits gets its frame anyway. X11 has no such answers;
//! its windows are resized at once.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-25
//! **anvil** (`shell/grabs.rs`, MIT): the `Resizing` state, and moving the window only with the
//! commit of the acknowledged size. **sway** (`seatop_move_floating.c`,
//! `seatop_resize_floating.c`, MIT): no pointer focus during the operation; X11 and Wayland
//! requests only for floating windows. sway (`seatop_move_tiling.c`, read 2026-12-31): a tile is
//! lifted after 9 pixels, and a rectangle shows where it goes. **dwl** (`moveresize`, GPL, behaviour only): refuses
//! fullscreen windows, snaps to the usable area. No code was copied.

mod tabs;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::backend::input::ButtonState;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Serial};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{ToplevelState, ToplevelSurface, XdgToplevelSurfaceData};
use trellis_pointer::{Edges, Move, Resize, SizeLimits, snap_to_area};
use trellis_proto::{Rect, WindowSummary};

use super::HeadlessWaylandState;
use crate::cursor::CursorShape;
use crate::transaction::{ReadyWhen, serial_reached};
use crate::workspace::TileGrip;

/// `BTN_LEFT`.
const LEFT_BUTTON: u32 = 0x110;
/// `BTN_RIGHT`.
const RIGHT_BUTTON: u32 = 0x111;
/// The least size of a window's content for clients that declare none (sway's defaults).
const MIN_CONTENT: (u32, u32) = (75, 50);

/// How far the pointer goes before a tile is lifted (sway's distance).
const LIFT_PX: f64 = 9.0;

/// What a client may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragRequest {
    /// To be moved.
    Move,
    /// To be resized at these edges.
    Resize(Edges),
}

/// A surface, where it is, and where the pointer is.
type PointerPlace = (WlSurface, Point<f64, Logical>, (f64, f64));

/// The mouse and the window it holds.
#[derive(Debug, Default)]
pub(super) struct PointerDrag {
    active: Option<ActiveDrag>,
    resize: Option<FloatingResize>,
    /// Buttons whose press no client saw, so that no client sees the release either.
    swallowed: Vec<u32>,
    /// In a nested session Alt is Super, because the outer desktop takes Super itself.
    alt_is_super: bool,
    /// The surface that was last told where the pointer is, its place, and the pointer's.
    pub(super) last_told: Option<PointerPlace>,
    /// The places of other tiles that were outlined last.
    others: Vec<Rect>,
}

#[derive(Debug, Clone, Copy)]
struct ActiveDrag {
    window: u64,
    /// The drag ends when this button is released.
    button: u32,
    /// Privacy Blackout was on when it started.
    blackout: bool,
    what: What,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    /// Move a floating window. `told` is where its X11 client last heard it is.
    /// Once the pointer is away from `start`, the window can be dropped on tabs.
    Move {
        from: Move,
        told: Rect,
        start: (f64, f64),
        lifted: bool,
    },
    /// Resize a floating window; the rest is in [`PointerDrag::resize`], which outlives this.
    Resize(Edges),
    /// Swap a tile with the one the pointer enters, once it is `lifted`.
    /// `landing` is where the outline was drawn last.
    Swap {
        from: (f64, f64),
        lifted: bool,
        landing: Option<Rect>,
    },
    /// A tab pressed at `from`: moves it along its strip, or takes its window out.
    Tab { from: (f64, f64) },
    /// Drag the borders between tiles.
    Split { grip: TileGrip, edges: Edges },
}

impl What {
    const fn is_floating(self) -> bool {
        matches!(self, Self::Move { .. } | Self::Resize(_))
    }
}

/// A floating window being resized, until its client has drawn at the last size.
#[derive(Debug, Clone, Copy)]
struct FloatingResize {
    window: u64,
    from: Resize,
    /// The frame the user asked for last.
    asked: Rect,
    /// The configure the client has yet to answer, and since when.
    waiting: Option<(u32, Instant)>,
    /// The button is still down.
    held: bool,
}

/// A window's frame, and whether it floats.
#[derive(Debug, Clone, Copy)]
struct DragFrame {
    rect: Rect,
    floating: bool,
}

impl HeadlessWaylandState {
    /// Whether a window is being moved or resized with the mouse.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag.active.is_some()
    }

    /// Whether the once-per-pump step has something to do soon.
    #[must_use]
    pub const fn drag_needs_ticks(&self) -> bool {
        self.drag.active.is_some() || self.drag.resize.is_some()
    }

    /// Whether the divider between tiles is being dragged.
    pub(super) fn is_dragging_split(&self) -> bool {
        self.drag
            .active
            .is_some_and(|drag| matches!(drag.what, What::Split { .. }))
    }

    /// With `on`, takes Alt for Super with the mouse, as the nested backend does for keys.
    pub const fn use_alt_as_super(&mut self, on: bool) {
        self.drag.alt_is_super = on;
    }

    /// The image for the pointer while a window is dragged.
    pub(super) fn drag_cursor(&self) -> Option<CursorShape> {
        self.drag.active.and_then(|drag| match drag.what {
            What::Move { .. } | What::Swap { .. } => Some(CursorShape::Move),
            What::Resize(edges) => Some(CursorShape::for_edges(edges)),
            What::Split { grip, edges } => Some(CursorShape::for_edges(match grip.moves() {
                (true, false) => Edges::RIGHT,
                (false, true) => Edges::BOTTOM,
                _ => edges,
            })),
            What::Tab { .. } => None,
        })
    }

    /// Looks at a button before anyone else does; `true` if it belongs to a drag.
    pub(super) fn drag_takes_button(&mut self, button: u32, state: ButtonState) -> bool {
        if state == ButtonState::Pressed {
            if self.is_dragging() {
                self.drag.swallowed.push(button);
            }
            return self.is_dragging();
        }
        if self.drag.active.is_some_and(|drag| drag.button == button) {
            self.drop_lifted();
            self.end_drag();
        }
        let held = self.drag.swallowed.iter().position(|b| *b == button);
        held.map(|at| self.drag.swallowed.swap_remove(at)).is_some()
    }

    /// Super is held, alone or with others: no client may hold the pointer.
    pub(super) fn frees_pointer(&self) -> bool {
        let mods = self.keyboard.modifier_state();
        if self.drag.alt_is_super {
            mods.alt
        } else {
            mods.logo
        }
    }

    /// Whether `Alt` stands in for `Super` (see [`Self::use_alt_as_super`]).
    pub(super) const fn alt_is_super(&self) -> bool {
        self.drag.alt_is_super
    }

    /// What is printed on the key the shortcuts call `Super`.
    pub(super) const fn main_key(&self) -> &'static str {
        if self.alt_is_super() { "Alt" } else { "Super" }
    }

    /// Exactly Super is held.
    pub(super) fn super_held(&self) -> bool {
        let mods = self.keyboard.modifier_state();
        let (wanted, other) = if self.drag.alt_is_super {
            (mods.alt, mods.logo)
        } else {
            (mods.logo, mods.alt)
        };
        wanted && !other && !mods.ctrl && !mods.shift
    }

    /// A press on `window`: starts a drag if Super is held. `true` if the click is the
    /// compositor's, even where there is nothing to drag.
    pub(super) fn begin_super_drag(&mut self, window: u64, button: u32) -> bool {
        if !self.super_held()
            || !matches!(button, LEFT_BUTTON | RIGHT_BUTTON)
            // A click or a drag and drop of the client's own is under way.
            || self.pointer.is_grabbed()
        {
            return false;
        }
        self.drag.swallowed.push(button);
        self.settle_resize();
        let Some(frame) = self.draggable(window) else {
            return true;
        };
        let what = match (button, frame.floating) {
            (LEFT_BUTTON, true) => Some(self.start_move(frame.rect)),
            (LEFT_BUTTON, false) => Some(What::Swap {
                from: self.pointer_pos,
                lifted: false,
                landing: None,
            }),
            (_, true) => {
                let (x, y) = self.pointer_pos;
                Some(self.start_resize(window, frame.rect, Edges::nearest(frame.rect, x, y)))
            }
            (_, false) => {
                let at = self.pointer_pos;
                let edges = Edges::nearest(frame.rect, at.0, at.1);
                let grip = self.core.grip_tile(window, edges, at);
                grip.map(|grip| What::Split { grip, edges })
            }
        };
        if let Some(what) = what {
            self.begin_drag(window, button, what);
        }
        true
    }

    /// The client of `surface` asks for a drag with the press `serial`.
    pub(super) fn toplevel_asks_for_drag(
        &mut self,
        surface: &ToplevelSurface,
        serial: Serial,
        request: DragRequest,
    ) {
        let root = surface.wl_surface();
        if let Some(window) = self.toplevels.get(&root.id()).map(|t| t.window_id) {
            self.begin_client_drag(window, root, Some(serial), request);
        }
    }

    /// The client of `root`, the surface of `window`, asks to be dragged. `serial` is the press
    /// it means; X11 has none. Ignored unless that press is still held.
    pub(crate) fn begin_client_drag(
        &mut self,
        window: u64,
        root: &WlSurface,
        serial: Option<Serial>,
        request: DragRequest,
    ) {
        let pointer = self.pointer.clone();
        let Some(press) = pointer.grab_start_data() else {
            return;
        };
        let own = press.focus.as_ref().is_some_and(|(surface, _)| {
            // Every X11 window belongs to the one client `Xwayland`.
            if serial.is_some() {
                surface.id().same_client_as(&root.id())
            } else {
                surface == root
            }
        });
        if !own
            || serial.is_some_and(|serial| !pointer.has_grab(serial))
            || self.session_locked
            || self.is_dragging()
        {
            return;
        }
        self.settle_resize();
        let Some(frame) = self.draggable(window).filter(|frame| frame.floating) else {
            return;
        };
        let what = match request {
            DragRequest::Move => self.start_move(frame.rect),
            DragRequest::Resize(edges) => self.start_resize(window, frame.rect, edges),
        };
        self.begin_drag(window, press.button, what);
        let (serial, time) = (self.alloc_serial(), self.elapsed_ms());
        pointer.unset_grab(self, serial, time);
        self.sync_pointer_focus();
    }

    const fn start_move(&self, frame: Rect) -> What {
        What::Move {
            from: Move::new(frame, self.pointer_pos),
            told: frame,
            start: self.pointer_pos,
            lifted: false,
        }
    }

    fn start_resize(&mut self, window: u64, frame: Rect, edges: Edges) -> What {
        let limits = self.size_limits(window);
        self.drag.resize = Some(FloatingResize {
            window,
            from: Resize::new(frame, edges, self.pointer_pos, limits),
            asked: frame,
            waiting: None,
            held: true,
        });
        What::Resize(edges)
    }

    fn begin_drag(&mut self, window: u64, button: u32, what: What) {
        self.drag.active = Some(ActiveDrag {
            window,
            button,
            blackout: self.core.privacy_gate().state().active,
            what,
        });
        // Tells the client that a resize begins, and takes the pointer off it.
        self.push_all_toplevel_configures();
        self.sync_pointer_focus();
        self.redraw_hints.cursor = true;
    }

    /// Where window `id` is, if it can be dragged at all.
    fn draggable(&self, id: u64) -> Option<DragFrame> {
        if !self.core.is_on_display(id) || self.core.is_fullscreen(id) {
            return None;
        }
        self.core.window_placement(id).map(|placed| DragFrame {
            rect: placed.geometry,
            floating: self.core.floats(id),
        })
    }

    /// The sizes window `id`'s frame may have.
    fn size_limits(&self, id: u64) -> SizeLimits {
        let (min, max) = self.declared_limits(id).unwrap_or_default();
        // Ours only where the client has no least size, and never above its greatest.
        let least = |own: u32, ours: u32, most: u32| match (own, most) {
            (0, 0) => ours,
            (0, most) => ours.min(most),
            (own, _) => own,
        };
        let min = (
            least(min.0, MIN_CONTENT.0, max.0),
            least(min.1, MIN_CONTENT.1, max.1),
        );
        let border = u32::from(self.core.config().theme.border_px);
        SizeLimits::new(min, max).with_border(border)
    }

    fn is_x11(&self, id: u64) -> bool {
        self.x11_windows.values().any(|x| x.window_id == Some(id))
    }

    /// The window of `drag` is still there to be dragged in the same way.
    fn drag_has_window(&self, drag: ActiveDrag) -> bool {
        self.draggable(drag.window).is_some_and(|frame| {
            if matches!(drag.what, What::Tab { .. }) {
                self.core.tabs_of(drag.window).is_some()
            } else {
                frame.floating == drag.what.is_floating()
            }
        })
    }

    /// Whether the drag may go on. See the module docs.
    fn drag_holds(&self, drag: ActiveDrag) -> bool {
        !self.session_locked
            && (drag.blackout || !self.core.privacy_gate().state().active)
            && self.drag_has_window(drag)
    }

    /// The pointer moved. `true` if a drag has it.
    pub(super) fn drag_moves(&mut self) -> bool {
        let Some(drag) = self.drag.active else {
            return false;
        };
        if !self.drag_holds(drag) {
            self.end_drag();
            return false;
        }
        match drag.what {
            What::Move { from, .. } => self.move_step(drag.window, from),
            What::Swap { from, lifted, .. } => self.swap_step(drag.window, from, lifted),
            What::Tab { from } => self.tab_step(drag.window, from),
            // The client has to answer these: once per tick is enough.
            What::Resize(_) | What::Split { .. } => {}
        }
        true
    }

    fn move_step(&mut self, window: u64, from: Move) {
        let at = self.pointer_pos;
        if let Some(active) = &mut self.drag.active
            && let What::Move { start, lifted, .. } = &mut active.what
        {
            *lifted |= (at.0 - start.0).hypot(at.1 - start.1) >= LIFT_PX;
        }
        let mut to = from.at(self.pointer_pos);
        if let Some(area) = self.core.work_area_of(window) {
            let distance = u32::from(self.core.config().input.drag_snap_px);
            to = snap_to_area(to, area, distance);
        }
        self.place_dragged(window, to);
    }

    /// The place the dragged tile has when the button is let go of, once it is lifted.
    pub(super) fn landing_place(&self) -> Option<Rect> {
        let drag = self.drag.active?;
        match drag.what {
            What::Swap { lifted: true, .. } => self.landing_of(drag.window),
            What::Move { lifted: true, .. } => self.landing_on_tabs(drag.window),
            _ => None,
        }
    }

    /// The places other tiles get when the lifted one is let go of.
    pub(super) fn places_of_others(&self) -> Vec<Rect> {
        match self.drag.active {
            Some(ActiveDrag {
                window,
                what: What::Swap { lifted: true, .. },
                ..
            }) => self.others_after(window),
            _ => Vec::new(),
        }
    }

    /// A floating window is moved: the outline is above it, or it would hide the tabs' one.
    pub(super) fn moves_floating(&self) -> bool {
        self.drag
            .active
            .is_some_and(|drag| matches!(drag.what, What::Move { .. }))
    }

    fn swap_step(&mut self, window: u64, from: (f64, f64), lifted: bool) {
        if !lifted {
            let (x, y) = self.pointer_pos;
            if (x - from.0).hypot(y - from.1) < LIFT_PX {
                return;
            }
        }
        if let Some(other) = self.window_id_under_pointer()
            && !self.swaps_at_the_end(other)
            && self.core.swap_tiles(window, other)
        {
            self.after_core_change();
        }
        let landing = self.landing_of(window);
        let others = self.others_after(window);
        self.surface_dirty |= self.drag.others != others;
        self.drag.others = others;
        if let Some(active) = &mut self.drag.active {
            let now = What::Swap {
                from,
                lifted: true,
                landing,
            };
            self.surface_dirty |= active.what != now;
            active.what = now;
        }
    }

    fn split_step(&mut self, grip: &TileGrip) {
        if self.core.pull_grip(grip, self.pointer_pos) {
            self.after_core_change();
        }
    }

    /// Puts a floating window at `frame` at once, without an animation.
    fn place_dragged(&mut self, window: u64, frame: Rect) {
        if let Some(placed) = self.core.set_floating_geometry(window, frame) {
            self.motions.follow(window, placed);
            self.surface_dirty = true;
        }
    }

    /// Once per pump: the steps that need an answer of the client, and the end of a drag whose
    /// window is no longer there for it.
    pub(super) fn tick_drag(&mut self, now: Instant) {
        if let Some(drag) = self.drag.active {
            if self.drag_holds(drag) {
                self.drag_step(drag, now, false);
            } else {
                self.end_drag();
            }
        }
        self.tick_settling(now);
    }

    /// Follows the pointer; `last`: nothing comes after it, so nothing may be left for later.
    fn drag_step(&mut self, drag: ActiveDrag, now: Instant, last: bool) {
        match drag.what {
            What::Move { told, .. } => {
                let Some(frame) = self.draggable(drag.window) else {
                    return;
                };
                if frame.rect != told && self.is_x11(drag.window) {
                    self.push_all_toplevel_configures();
                    if let Some(active) = &mut self.drag.active
                        && let What::Move { told, .. } = &mut active.what
                    {
                        *told = frame.rect;
                    }
                }
            }
            What::Resize(_) => self.resize_step(now, last),
            What::Split { grip, .. } if last || !self.layout_txn.is_pending() => {
                self.split_step(&grip);
            }
            What::Split { .. } | What::Swap { .. } | What::Tab { .. } => {}
        }
    }

    fn resize_step(&mut self, now: Instant, last: bool) {
        let timeout = self.layout_txn.timeout();
        let to = self.pointer_pos;
        let Some(resize) = &mut self.drag.resize else {
            return;
        };
        let busy = resize
            .waiting
            .is_some_and(|(_, since)| !is_over(since, timeout, now));
        let wanted = resize.from.at(to);
        if !last && (busy || wanted == resize.asked) {
            return;
        }
        resize.asked = wanted;
        resize.held = !last;
        let window = resize.window;
        if self.is_x11(window) {
            self.place_dragged(window, wanted);
        }
        self.push_all_toplevel_configures();
    }

    /// Ends the drag, if there is one, where the pointer is now.
    pub(crate) fn end_drag(&mut self) {
        let Some(drag) = self.drag.active else {
            return;
        };
        if self.drag_has_window(drag) {
            self.drag_step(drag, Instant::now(), true);
        } else {
            self.drag.resize = None;
            // The client still believes that it is being resized.
            self.push_all_toplevel_configures();
        }
        // The outline goes away.
        self.surface_dirty |= matches!(
            drag.what,
            What::Swap { lifted: true, .. } | What::Move { lifted: true, .. }
        );
        self.drag.active = None;
        self.tick_settling(Instant::now());
        self.sync_pointer_focus();
        self.redraw_hints.cursor = true;
    }

    /// Input went elsewhere (another VT, a nested window without the focus): the drag ends, and
    /// releases of buttons that are down now never arrive.
    pub fn drag_loses_input(&mut self) {
        self.end_drag();
        self.drag.swallowed.clear();
    }

    /// Lets go of a resize whose client has drawn, will not, or is no longer resizable.
    fn tick_settling(&mut self, now: Instant) {
        let Some(resize) = self.drag.resize.filter(|resize| !resize.held) else {
            return;
        };
        let timeout = self.layout_txn.timeout();
        if !self.is_floating_on_screen(resize.window) {
            self.drag.resize = None;
        } else if resize
            .waiting
            .is_none_or(|(_, since)| is_over(since, timeout, now))
        {
            self.settle_resize();
        }
    }

    fn is_floating_on_screen(&self, id: u64) -> bool {
        self.draggable(id).is_some_and(|frame| frame.floating)
    }

    /// Ends a resize that waits for its client. One that never answered has its frame changed
    /// now, so that the frame is what the client was told.
    fn settle_resize(&mut self) {
        if let Some(resize) = self.drag.resize.take()
            && resize.waiting.is_some()
        {
            self.place_dragged(resize.window, resize.asked);
        }
    }

    /// The frame to configure `summary`'s window for: the one asked for during a resize.
    pub(super) fn configured_frame(&self, summary: &WindowSummary) -> Rect {
        self.drag
            .resize
            .filter(|r| r.window == summary.id && summary.floating && !summary.fullscreen)
            .map_or(summary.geometry, |r| r.asked)
    }

    /// Whether window `id` is to be told that it is being resized.
    pub(super) fn is_resizing(&self, id: u64) -> bool {
        self.drag
            .resize
            .is_some_and(|resize| resize.window == id && resize.held)
    }

    /// Notes the configures just sent.
    pub(super) fn note_resize_configure(&mut self, waits: &HashMap<u64, ReadyWhen>) {
        if let Some(resize) = &mut self.drag.resize
            && let Some(ReadyWhen::AckedSerial(serial)) = waits.get(&resize.window)
        {
            resize.waiting = Some((*serial, Instant::now()));
        }
    }

    /// `surface` committed: a window being resized takes the size its client drew.
    pub(super) fn note_resize_commit(&mut self, surface: &WlSurface) {
        let Some(resize) = self.drag.resize else {
            return;
        };
        if self
            .toplevels
            .get(&surface.id())
            .is_none_or(|t| t.window_id != resize.window)
        {
            return;
        }
        if self.is_floating_on_screen(resize.window)
            && let Some((width, height)) = self.shown_client_size(surface)
        {
            let both = u32::from(self.core.config().theme.border_px).saturating_mul(2);
            let frame = resize
                .from
                .sized(width.saturating_add(both), height.saturating_add(both));
            self.place_dragged(resize.window, frame);
        }
        let acked = with_states(surface, |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
            data.lock().ok()?.current_serial.map(u32::from)
        });
        if let Some((serial, _)) = resize.waiting
            && acked.is_some_and(|acked| serial_reached(acked, serial))
        {
            self.drag.resize = Some(FloatingResize {
                waiting: None,
                ..resize
            });
        }
    }
}

/// `timeout` has passed since `since`.
fn is_over(since: Instant, timeout: Duration, now: Instant) -> bool {
    now.saturating_duration_since(since) >= timeout
}

/// Sets or unsets the `resizing` state.
pub(super) fn set_resizing(state: &mut ToplevelState, on: bool) {
    if on {
        state.states.set(xdg_toplevel::State::Resizing);
    } else {
        state.states.unset(xdg_toplevel::State::Resizing);
    }
}
