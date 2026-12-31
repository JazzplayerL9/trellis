//! Wayland side of window animations (the timeline itself is [`crate::look::motion`]).
//!
//! Once per pump, and once more right before a frame is drawn, the *presented* layout is shown
//! to [`crate::look::motion::Motions`]. Animations therefore start from what was on screen and
//! only once a layout transaction has committed: they come after the mechanism that keeps
//! frames whole, never instead of it. Input, focus, configures and IPC use the core's state
//! and do not know that anything moves.
//!
//! Closed windows animate from a [`ClosingSnapshot`]: a tiled window's ghost is handed over
//! when its transaction commits, a floating one's is taken when it closes.
//!
//! **Fail closed**: the session lock, the start of Privacy Blackout, an output change and
//! turning animations off drop every animation and snapshot at once
//! ([`HeadlessWaylandState::finish_layout_transaction`]).

use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use trellis_proto::Rect;

use super::HeadlessWaylandState;
use super::layout_txn::ClosingSnapshot;
use crate::look::motion::Shown;

impl HeadlessWaylandState {
    /// Uses `now` as the time for animations instead of the real clock (`None`: the real
    /// clock again), so tests can stop at any point of an animation.
    pub const fn set_motion_clock(&mut self, now: Option<Instant>) {
        self.motion_clock = now;
    }

    pub(super) fn motion_now(&self) -> Instant {
        self.motion_clock.unwrap_or_else(Instant::now)
    }

    /// `true` while a window animation is running (tests and diagnostics).
    #[must_use]
    pub fn motion_active(&self) -> bool {
        self.motions.active()
    }

    /// Brings animations, the backdrop and the night's colors up to date and asks for a
    /// frame if something on screen changed because of it. Asks for nothing once all is still.
    pub(crate) fn tick_look(&mut self) {
        self.tick_daylight();
        self.refresh_tab_strips();
        let theme = &self.core.config().theme;
        let duration = theme
            .animations
            .then(|| Duration::from_millis(u64::from(theme.animation_ms)));
        let off = self.motions.configure(duration);
        self.free_snapshots(off);
        if self.session_locked {
            self.reset_motion();
            return;
        }
        if !self.motions.enabled() {
            return;
        }
        let wm = self.presented_wm_state();
        let tags = wm
            .outputs
            .first()
            .map_or(1_u16, trellis_proto::OutputState::window_tags);
        let roots = self.window_roots();
        let has_content = |id: u64| {
            roots.iter().any(|(window, root)| {
                *window == id
                    && (self.shm_for(&root.id()).is_some() || self.dmabuf_for(&root.id()).is_some())
            })
        };
        let mut visible: Vec<Shown> = wm
            .windows
            .iter()
            .filter(|w| (w.tag_mask & tags) != 0 && has_content(w.id))
            .map(|w| Shown {
                id: w.id,
                rect: w.geometry,
            })
            .collect();
        // A closed window is still on screen until its transaction commits.
        visible.extend(
            self.layout_txn
                .ghosts()
                .filter(|g| (g.tag_mask & tags) != 0)
                .map(|g| Shown {
                    id: g.id,
                    rect: g.rect,
                }),
        );
        if self.is_dragging_split() {
            for window in &visible {
                self.motions.follow(window.id, window.rect);
            }
        }
        self.motions
            .note_tabs(self.core.all_tabs(), |id| self.core.has_window(id));
        let hold = self.layout_txn.is_pending();
        let step = self
            .motions
            .observe(self.motion_now(), tags, &visible, hold);
        self.redraw_hints.gpu |= step.redraw;
        self.free_snapshots(step.freed);
    }

    /// Starts fading out a closed window from `snapshot`, or frees it if animations are off.
    pub(super) fn animate_close(&mut self, id: u64, rect: Rect, snapshot: ClosingSnapshot) {
        let freed = self.motions.close(self.motion_now(), id, rect, snapshot);
        self.free_snapshots(freed);
        self.redraw_hints.gpu = true;
    }

    /// Drops every animation and snapshot at once.
    pub(super) fn reset_motion(&mut self) {
        let freed = self.motions.reset();
        self.free_snapshots(freed);
    }

    fn free_snapshots(&mut self, snapshots: Vec<ClosingSnapshot>) {
        for snapshot in snapshots {
            self.release_snapshot(snapshot);
        }
    }
}
