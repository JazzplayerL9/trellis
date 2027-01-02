//! Fullscreen windows: who may cover an output, and for how long.
//!
//! A fullscreen window has its output's whole rectangle, over the bar's place too. It keeps the
//! place it had: a tiled one its slot in the layout (its neighbours keep their size, unseen), a
//! floating one its rectangle. [`ManagedWindow::windowed`] holds that place, and leaving
//! fullscreen goes back to it.
//!
//! One rule decides what covers the screen: **the window with the focus does.**
//! - Only the focused window can become fullscreen while it is on screen. A window in the
//!   background that asks is refused, so nothing covers the screen by itself. A window on a tag
//!   that is not shown may ask; it covers once the user goes there and it has the focus.
//! - When a *tiled* window gets the focus (a new one opens, a focus key), fullscreen ends,
//!   because the focused window would be invisible otherwise. One that has not drawn yet is
//!   invisible anyway, so it ends fullscreen only when it does: `wl-copy` and `wl-paste` never
//!   do, and a copy in a fullscreen terminal must not end that.
//! - When a *floating* window gets the focus (a dialog, the quick note), it rises above the
//!   fullscreen window, which stays. It stays above when the focus goes back, so moving the
//!   pointer does not bury a half-written note. Floating windows that were open before stay
//!   below.
//! - On a tag that is not shown nothing changes, so coming back finds the window fullscreen.
//!
//! Hence at most one shown window per output is fullscreen after every operation
//! ([`CompositorCore::settle_fullscreen`]), and [`trellis_proto::WmState::fullscreen_window_on`]
//! has one answer.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), upstream sources read 2026-12-25
//! - **`dwl`** (`dwl.c`: `mapnotify`, `focusstack`, `focustop`, `setfullscreen`; GPL, behavior
//!   only): a new window on the same tags ends fullscreen; the focus keys do nothing meanwhile;
//!   children of the fullscreen window are shown above it; the old geometry is kept and a black
//!   rectangle lies behind the window.
//! - **sway** (`sway/tree/view.c` `should_focus`, `sway/commands/focus.c`,
//!   `sway/input/seat.c`; MIT): a new window opens below without the focus; focusing a hidden
//!   window by command ends fullscreen first. It counts a window from its first buffer on
//!   (`sway/desktop/xdg_shell.c` `handle_map`).
//! - **`KWin`** (`src/window.cpp` `isActiveFullScreen`, `src/layers.cpp`; GPL, behavior only): a
//!   fullscreen window is in the top layer only while it, or a window belonging to it, is active.
//! - **niri** (`src/niri.rs`, `src/layout/scrolling.rs`; GPL, behavior only): the active column
//!   covers the `top` layer while it is fullscreen; `overlay` stays above.
//!
//! Trellis follows `dwl` for new windows (what the user opens is seen at once), sway for the
//! focus keys, and widens `dwl`'s exception for children to every focused floating window.

use super::{CompositorCore, ManagedWindow};
use trellis_proto::Rect;

impl ManagedWindow {
    pub(super) const fn is_fullscreen(&self) -> bool {
        self.windowed.is_some()
    }

    /// Its geometry when it is not fullscreen: the current one, or the one to go back to.
    pub(super) fn windowed_geometry(&self) -> Rect {
        self.windowed.unwrap_or(self.geometry)
    }

    /// Changes [`Self::windowed_geometry`]; a fullscreen window keeps covering its output.
    pub(super) const fn set_windowed_geometry(&mut self, rect: Rect) {
        if let Some(windowed) = &mut self.windowed {
            *windowed = rect;
        } else {
            self.geometry = rect;
        }
    }
}

impl CompositorCore {
    /// Whether window `id` is fullscreen (on a tag that is not shown, too).
    #[must_use]
    pub fn is_fullscreen(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(ManagedWindow::is_fullscreen)
    }

    /// Whether any window is fullscreen, on whatever tag.
    pub(crate) fn any_fullscreen(&self) -> bool {
        self.windows.values().any(ManagedWindow::is_fullscreen)
    }

    /// Whether floating window `id` got the focus over a fullscreen window and so is shown above
    /// it. Means nothing while no window is fullscreen.
    #[must_use]
    pub fn is_above_fullscreen(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|w| w.above_fullscreen && self.is_floating(w))
    }

    /// Makes window `id` fullscreen or ends that, and returns whether it is fullscreen now.
    /// Refused for a window that is on screen without the focus; see the module docs.
    pub fn set_fullscreen(&mut self, id: u64, on: bool) -> bool {
        let Some(win) = self.windows.get(&id) else {
            return false;
        };
        if win.is_fullscreen() == on {
            return on;
        }
        if on {
            if self.is_window_shown(id) && self.focused_window != Some(id) {
                return false;
            }
            let (output, tags) = (win.output.clone(), win.tags);
            for other in self.windows.values_mut() {
                if other.output == output && other.tags.intersects(tags) {
                    other.above_fullscreen = false;
                }
            }
            let had_drawn = self.windows.get_mut(&id).is_none_or(|win| {
                win.windowed = Some(win.geometry);
                std::mem::replace(&mut win.has_drawn, true)
            });
            if !had_drawn {
                // It has the focus, but another one may still cover the output.
                let _ = self.settle_fullscreen();
            }
        } else {
            self.end_fullscreen(id);
        }
        self.relayout_all();
        self.is_fullscreen(id)
    }

    /// Window `id` covered its screen before the reload and does so again, on a tag out of view as
    /// soon as that is looked at.
    pub(crate) fn restore_fullscreen(&mut self, id: u64) {
        if self.set_fullscreen(id, true)
            && let Some(win) = self.windows.get(&id)
            && let Some(out) = self.outputs.get_mut(&win.output)
        {
            out.last_focused_by_tag.insert(win.tags.bits(), id);
        }
    }

    /// Window `id` has something to show now. Returns whether that ended a fullscreen.
    pub(crate) fn window_drew(&mut self, id: u64) -> bool {
        let Some(win) = self.windows.get_mut(&id).filter(|win| !win.has_drawn) else {
            return false;
        };
        win.has_drawn = true;
        let left = self.settle_fullscreen();
        if left {
            self.relayout_all();
        }
        left
    }

    /// Toggles fullscreen for the focused window. `false` if there is none.
    pub fn toggle_fullscreen(&mut self) -> bool {
        let Some(id) = self.focused_window else {
            return false;
        };
        let _ = self.set_fullscreen(id, !self.is_fullscreen(id));
        true
    }

    /// Gives `id` its old geometry back. A tiled window gets its slot from the relayout that has
    /// to follow; a floating one is kept reachable if the output shrank meanwhile.
    fn end_fullscreen(&mut self, id: u64) {
        let Some(rect) = self.windows.get_mut(&id).and_then(|w| w.windowed.take()) else {
            return;
        };
        if let Some(win) = self.windows.get_mut(&id) {
            win.geometry = rect;
        }
        self.keep_in_reach(id);
    }

    /// Applies the rule in the module docs to every output after focus, tags or windows
    /// changed. Returns whether a window left fullscreen.
    pub(super) fn settle_fullscreen(&mut self) -> bool {
        let outputs: Vec<String> = self.outputs.keys().cloned().collect();
        let mut left = false;
        for output in outputs {
            let covering: Vec<u64> = self
                .window_order
                .iter()
                .copied()
                .filter(|&id| self.is_fullscreen(id) && self.is_window_visible_on(id, &output))
                .collect();
            if covering.is_empty() {
                continue;
            }
            let current = self
                .focused_window
                .filter(|&id| self.is_window_visible_on(id, &output))
                .or_else(|| self.most_recent_visible_window_on(&output));
            if let Some(id) = current
                && !self.floats(id)
                && self.windows.get(&id).is_some_and(|win| !win.has_drawn)
            {
                continue;
            }
            let keep = current.and_then(|id| {
                if covering.contains(&id) {
                    return Some(id);
                }
                if !self.floats(id) {
                    return None;
                }
                self.windows.get_mut(&id)?.above_fullscreen = true;
                let recent = self.focus_history.iter().rev().copied();
                recent
                    .chain(covering.iter().copied())
                    .find(|id| covering.contains(id))
            });
            for id in covering {
                if keep != Some(id) {
                    self.end_fullscreen(id);
                    left = true;
                }
            }
        }
        left
    }

    /// Gives every fullscreen window its output's rectangle.
    pub(super) fn cover_outputs(&mut self) {
        for win in self.windows.values_mut() {
            if win.is_fullscreen()
                && let Some(out) = self.outputs.get(&win.output)
            {
                win.geometry = out.geometry;
            }
        }
    }
}

#[cfg(test)]
mod tests;
