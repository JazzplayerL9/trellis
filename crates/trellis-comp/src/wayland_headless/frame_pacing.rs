//! Who gets a `wl_surface.frame` callback, and which commits ask for a redraw.
//!
//! A frame callback tells a client "now is a good time to draw the next frame". Sending one
//! to every surface after every frame made a spinner, a video or a build log on a tag that
//! is not shown cost exactly as much as a visible one: the client drew at full rate, and
//! each of its commits made the compositor draw the whole screen again for nothing.
//!
//! # Rules
//! - A surface tree that is **presented** gets its callbacks after every drawn frame, as
//!   before, and its commits ask for a redraw.
//! - A presented surface that commits a frame request **without a new buffer** changes nothing
//!   on screen, so no drawn frame would ever answer it. It is answered without drawing, at
//!   most once per [`CALLBACK_INTERVAL`]. Firefox does this between video frames; left
//!   unanswered, the video froze until something else on screen changed.
//! - One that is **not presented** gets them at most once per [`HIDDEN_FRAME_INTERVAL`], and
//!   its commits ask for nothing (the buffer is still stored, so the window is current the
//!   moment it is shown). Callbacks are never withheld for good: a client blocked on one
//!   (Mesa's `eglSwapBuffers` waits for it) would hang, could not answer a `configure`, and
//!   would hold up the layout transaction that shows it again.
//! - **Presented** errs on the side of "yes". Not presented are only: windows the core does
//!   not show (another tag, a hidden scratchpad, a swallowed terminal) while no layout
//!   transaction is pending and no animation runs (either may still draw them), and
//!   everything but the lock surface while the session is locked. Layer surfaces, popups and
//!   X11 menus count as presented when unlocked, except what "show desktop" takes out of view
//!   with the windows: X11 menus, and at its last step the widgets (see `show_desktop`), and
//!   except what lies wholly behind windows nothing shines through (see `behind`).
//! - Trellis's own bar and widgets, which redraw only once their last picture was shown, get
//!   their callbacks at most once per [`OWN_HIDDEN_INTERVAL`] while they are not presented.
//! - Superseded GPU buffers are released after every drawn frame as before; that never
//!   depends on who is presented.
//!
//! # Research (Rule #5)
//! - **Smithay 0.7** (`desktop::utils::send_frames_surface_tree`, MIT): sends a tree's
//!   callbacks if it is on its primary scan-out output, or if it has none and its last
//!   callback is older than a throttle. Used here as is; "primary scan-out output" is
//!   answered from the rules above.
//! - **Anvil** (`anvil/src/udev.rs`, `post_repaint`, MIT): the same call with a one-second
//!   throttle for surfaces that are not visible.
//! - **niri** (`src/niri.rs`, `send_frame_callbacks`, GPL-3.0, behaviour only): callbacks go
//!   to surfaces whose primary output was just drawn; others are served by a throttle of
//!   about a second, so that hidden clients keep running slowly instead of stalling.
//! - **sway / wlroots** (`sway/desktop/output.c`, MIT): frame-done events go only to views
//!   visible on the output being repainted; a hidden view gets none, so a client that
//!   waits for the callback pauses until it is shown. The throttle avoids that.
//!
//! No code was copied from these projects.

use std::time::{Duration, Instant};

use smithay::desktop::utils::send_frames_surface_tree;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::get_parent;

use super::layer_shell::is_own_surface;
use super::{HeadlessError, HeadlessWaylandServer, HeadlessWaylandState};

/// How often a surface that is not presented gets its frame callbacks.
pub const HIDDEN_FRAME_INTERVAL: Duration = Duration::from_secs(1);

/// The same for the bar and the widgets of Trellis. They wait for the callback with everything
/// they do, and nothing is lost by it: when they come into view, the frame that shows them
/// brings it. This is only in case one is lost.
pub const OWN_HIDDEN_INTERVAL: Duration = Duration::from_secs(60);

/// Shortest time between two rounds of frame callbacks that no drawn frame carries: one
/// refresh at 60 Hz, so a client that only asks for callbacks cannot run faster than that.
pub const CALLBACK_INTERVAL: Duration = Duration::from_millis(16);

/// Frame callbacks owed to presented surfaces that asked without changing the picture.
#[derive(Debug, Default)]
pub(super) struct FrameCallbacks {
    /// A presented surface waits for a callback that no redraw will bring.
    pub(super) owed: bool,
    /// When presented surfaces last got their callbacks.
    last_sent: Option<Instant>,
}

impl FrameCallbacks {
    /// Whether the owed callbacks may go out at `now`.
    fn due(&self, now: Instant) -> bool {
        self.owed
            && self
                .last_sent
                .is_none_or(|at| now.saturating_duration_since(at) >= CALLBACK_INTERVAL)
    }

    /// Presented surfaces were just served.
    const fn sent(&mut self, now: Instant) {
        self.owed = false;
        self.last_sent = Some(now);
    }
}

impl HeadlessWaylandState {
    /// Whether a presented surface waits for a frame callback although nothing will be drawn
    /// (the event loop then keeps its fast tick).
    #[must_use]
    pub const fn frame_callbacks_owed(&self) -> bool {
        self.frame_callbacks.owed
    }

    /// Whether core window `id` is on screen or may be drawn by a pending layout transaction
    /// or a running animation. Always `false` while the session is locked.
    fn window_is_presented(&self, id: u64) -> bool {
        !self.session_locked
            && (self.core.is_window_shown(id)
                || self.layout_txn.is_pending()
                || self.motion_active())
    }

    /// Whether the tree `surface` belongs to is presented (see the module rules).
    pub(super) fn surface_tree_is_presented(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if self.session_locked {
            let id = root.id();
            return self
                .lock_surfaces
                .iter()
                .any(|lock| lock.wl_surface().id() == id);
        }
        if self.tree_is_out_of_view(&root) || self.tree_is_behind(&root) {
            return false;
        }
        self.window_id_for_surface_tree(&root)
            .is_none_or(|id| self.window_is_presented(id))
    }

    /// Sends the frame callbacks of every mapped root: all of them for presented trees
    /// (unless `overdue_only`), and those that are overdue for the others.
    fn send_frames(&self, overdue_only: bool) {
        let time = self.start_time.elapsed();
        let output = &self.output;
        let unlocked = !self.session_locked;
        let send_within = |surface: &WlSurface, presented: bool, interval: Duration| {
            if presented && overdue_only {
                return;
            }
            send_frames_surface_tree(surface, output, time, Some(interval), |_, _| {
                presented.then(|| output.clone())
            });
        };
        let send = |surface: &WlSurface, presented: bool| {
            send_within(surface, presented, HIDDEN_FRAME_INTERVAL);
        };
        for tracked in self.toplevels.values() {
            send(
                tracked.surface.wl_surface(),
                self.window_is_presented(tracked.window_id),
            );
        }
        for x11 in self.x11_windows.values() {
            if let Some(wl) = x11.surface.wl_surface() {
                let presented = x11.window_id.map_or_else(
                    || unlocked && !self.tree_is_out_of_view(&wl),
                    |id| self.window_is_presented(id),
                );
                send(&wl, presented);
            }
        }
        let solid = self.solid_places();
        for ls in &self.layer_surfaces {
            let presented = unlocked && !self.is_hidden_widget(ls) && !self.is_behind(ls, &solid);
            let interval = if is_own_surface(ls) {
                OWN_HIDDEN_INTERVAL
            } else {
                HIDDEN_FRAME_INTERVAL
            };
            send_within(ls.wl_surface(), presented, interval);
        }
        for (popup, ..) in self.visible_popups() {
            send(&popup, unlocked);
        }
        for lock in &self.lock_surfaces {
            send(lock.wl_surface(), true);
        }
    }

    /// Call after every drawn frame: fires the pending `wl_surface::frame` callbacks of all
    /// presented surface trees (child subsurfaces included) and of other trees whose last
    /// callback is older than [`HIDDEN_FRAME_INTERVAL`], and releases superseded GPU `dmabuf`
    /// buffers.
    pub fn send_frame_callbacks(&mut self) {
        self.send_frames(false);
        self.frame_callbacks.sent(Instant::now());
        for buf in self.retired_dmabuf_buffers.drain(..) {
            buf.release();
        }
    }

    /// Call instead of [`Self::send_frame_callbacks`] when a redraw was asked for and nothing
    /// on screen turned out to differ, so that no frame was made. The callbacks are owed: no
    /// page flip paces the clients now, so they go out with the usual 16 ms between them.
    /// Superseded GPU buffers are released, for no later frame may come to do it.
    pub fn frame_not_needed(&mut self) {
        self.frame_callbacks.owed = true;
        for buf in self.retired_dmabuf_buffers.drain(..) {
            buf.release();
        }
    }

    /// Call regularly whether or not anything is drawn: fires the frame callbacks of surface
    /// trees that are not presented and whose last callback is older than
    /// [`HIDDEN_FRAME_INTERVAL`], so hidden clients advance slowly instead of stalling. Also
    /// answers presented surfaces that asked without a new buffer, at most once per
    /// 16 ms. GPU buffers are not released here: nothing was drawn.
    pub fn send_overdue_frame_callbacks(&mut self) {
        let now = Instant::now();
        let owed = self.frame_callbacks.due(now);
        self.send_frames(!owed);
        if owed {
            self.frame_callbacks.sent(now);
        }
    }
}

impl HeadlessWaylandServer {
    /// Fires pending `wl_surface::frame` callbacks (see
    /// [`HeadlessWaylandState::send_frame_callbacks`]) and flushes clients so apps like `foot`
    /// repaint smoothly after every frame.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn send_frame_callbacks(&mut self) -> Result<(), HeadlessError> {
        self.state.send_frame_callbacks();
        self.display.flush_clients()?;
        Ok(())
    }

    /// Fires the overdue frame callbacks of surfaces that are not presented (see
    /// [`HeadlessWaylandState::send_overdue_frame_callbacks`]) and flushes clients.
    ///
    /// # Errors
    /// Returns [`HeadlessError::Io`] if flushing outgoing Wayland events fails.
    pub fn send_overdue_frame_callbacks(&mut self) -> Result<(), HeadlessError> {
        self.state.send_overdue_frame_callbacks();
        self.display.flush_clients()?;
        Ok(())
    }
}
