//! A new tiled window moves nobody before it has drawn.
//!
//! Trellis maps a window at its initial commit, before it has a buffer, because the layout has
//! to exist to size its first configure. Its neighbours used to be told their new, smaller
//! sizes in the same moment. Some windows never draw: `wl-copy` and `wl-paste`, which many
//! terminal programs run at `Ctrl+C` and `Ctrl+V`, open one only to get the keyboard and are
//! gone some milliseconds later. The layout transaction kept that window off the screen, but
//! the terminal beside it was made smaller and larger again, and a full-screen program in it
//! redrew everything twice: the screen flickered at each copy and paste.
//!
//! Now a newcomer gets its size and the keyboard at once, and its neighbours stay as they are
//! ([`HeadlessWaylandState::holds_neighbour`]) until its first buffer, or for
//! [`LONGEST_HOLD`] at most. What they draw meanwhile is seen, and the time they have to redraw
//! begins after it ([`crate::transaction::LayoutTransactions::hold`]). If it goes before that,
//! nothing has changed for anybody. Another workspace in view ends the wait.
//!
//! A fullscreen window stays so until then, too, however long it takes: nothing else is seen
//! (`workspace::fullscreen`).
//!
//! # Research (Rule #5)
//! - **sway** (`desktop/xdg_shell.c`, MIT) and **Hyprland** (`desktop/view/Window.cpp`, BSD-3)
//!   take a window into the layout when its first buffer maps it, so one that never draws
//!   moves nothing. **niri** (GPL) and **`KWin`** (GPL) too.
//! - `wl-clipboard` opens no window where the compositor offers data control to every program.
//!   Trellis does not (see `clipboard_keeper`): any program could follow the clipboard with it.
//!
//! No code was copied.

use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use super::HeadlessWaylandState;

/// How long neighbours wait for a newcomer that has not drawn. The others wait without an end;
/// here other changes of the layout wait with it. 100 ms were too few for `wl-paste` on a busy
/// computer.
const LONGEST_HOLD: Duration = Duration::from_secs(1);

/// A tiled window that has not drawn yet.
#[derive(Debug, Clone, Copy)]
pub(super) struct Newcomer {
    until: Instant,
    /// The window that had the keyboard before it; its border stays lit meanwhile.
    pub(super) focused_before: Option<u64>,
}

impl Newcomer {
    pub(super) fn now(focused_before: Option<u64>) -> Self {
        let now = Instant::now();
        Self {
            until: now.checked_add(LONGEST_HOLD).unwrap_or(now),
            focused_before,
        }
    }
}

impl HeadlessWaylandState {
    /// The newcomer that the others wait for.
    pub(super) fn newcomer(&self) -> Option<Newcomer> {
        self.toplevels.values().find_map(|t| t.newcomer)
    }

    /// Whether the others wait for window `id`.
    pub(super) fn is_newcomer(&self, id: u64) -> bool {
        let mut all = self.toplevels.values();
        all.any(|t| t.window_id == id && t.newcomer.is_some())
    }

    /// `focused`, or the window that had the focus before it if it is a newcomer.
    pub(super) fn focus_to_show(&self, focused: Option<u64>) -> Option<u64> {
        let mut all = self.toplevels.values();
        all.find(|t| Some(t.window_id) == focused)
            .and_then(|t| t.newcomer)
            .map_or(focused, |wait| wait.focused_before)
    }

    /// Whether window `id` is not to be told a new size yet: it is in the tiled layout on
    /// screen, and a newcomer beside it has not drawn.
    pub(super) fn holds_neighbour(&self, id: u64) -> bool {
        self.newcomer().is_some() && self.layout_txn.shown_tiled_rect(id).is_some()
    }

    /// Call at each commit, before the layout transaction hears of it: the neighbours have to
    /// be waited for before the newcomer's answer ends the waiting.
    pub(super) fn newcomer_may_have_drawn(&mut self, surface: &WlSurface) {
        let id = surface.id();
        if self.committed_logical_size(&id).is_none() {
            return;
        }
        let Some(tracked) = self.toplevels.get_mut(&id) else {
            return;
        };
        let was_waited_for = tracked.newcomer.take().is_some();
        let ended_fullscreen = self.core.window_drew(tracked.window_id);
        if was_waited_for || ended_fullscreen {
            self.push_all_toplevel_configures();
        }
    }

    /// Nobody waits for a newcomer out of sight. Called before every relayout, and once per pump.
    pub(super) fn settle_newcomers(&mut self) {
        let seen = self.core.shown_tags();
        for tracked in self.toplevels.values_mut() {
            let id = tracked.window_id;
            if tracked.newcomer.is_some()
                && !self
                    .core
                    .spots()
                    .any(|spot| spot.id == id && !spot.floating && (spot.tag_mask & seen) != 0)
            {
                tracked.newcomer = None;
            }
        }
        let held = self.newcomer().is_some();
        self.layout_txn.hold(Instant::now(), held);
    }

    /// Ends a wait that took too long.
    pub(super) fn tick_newcomers(&mut self, now: Instant) {
        let mut ended = false;
        for tracked in self.toplevels.values_mut() {
            if tracked.newcomer.is_some_and(|wait| now >= wait.until) {
                tracked.newcomer = None;
                ended = true;
            }
        }
        if ended {
            self.push_all_toplevel_configures();
        } else {
            // One that closed is not waited for either.
            self.settle_newcomers();
        }
    }
}
