//! Show desktop: one key that gets the windows out of the way, without changing any of them.
//!
//! `Super+Ctrl+D` ([`crate::actions::CompositorAction::ShowDesktop`]) takes the windows of the
//! focused output out of view so that the widgets can be seen, and the same key brings them
//! back. Holding `Super+Ctrl` and tapping `D` again walks through all of [`ShowDesktop`]
//! instead: the windows as always, no windows, no widgets either (the wallpaper and the bar),
//! and round again.
//!
//! # One key, two ways to press it
//! As with `Alt+Tab` in KDE, which walks through the windows while `Alt` is held and goes
//! between the two most recent ones when it is tapped:
//! - **A new press** (the modifiers were let go since the last one) is
//!   [`CompositorCore::toggle_show_desktop`]: from the windows to the widgets; from the widgets
//!   or from the bare wallpaper straight back to the windows.
//! - **A further tap in the same hold** is [`CompositorCore::step_show_desktop`]: one step on.
//! - Letting go of the modifiers changes nothing on screen.
//! - Asked for by anything but the key (the AI, a menu, a button), it is always a new press.
//!
//! Which of the two a press is, [`crate::hold_gesture::HoldGesture`] knows; the core does not
//! see keys.
//!
//! # It is a view, not a state of the windows
//! Nothing about a window changes: not its tags, its tile, its floating rectangle, its
//! fullscreen state, its place in the stacking order or what is above a fullscreen window. The
//! output just shows none of them, exactly as if they were on a tag that is not selected
//! ([`CompositorCore::is_window_shown`] is `false`), and so everything that already treats
//! such windows correctly does the same here: no keyboard, no pointer, frame callbacks only at
//! the slow rate of hidden windows, no drag, while an idle inhibitor still counts. There is
//! nothing to restore, so nothing can be restored wrongly; coming back is the same layout
//! being shown again.
//!
//! # Rules
//! - **Per output.** The key acts on the focused output; other outputs keep their windows.
//!   The selected tags stay selected (the bar shows them), and the state belongs to that
//!   view: viewing a tag, the same one too, ends it.
//! - **The keyboard goes nowhere.** The focused window loses the focus and is remembered.
//!   `Super+Shift+C`, `Super+Shift+F` and the like find no focused window and do nothing.
//! - **Going back by the key** shows the windows again and gives the focus back to the
//!   window that had it, if it still exists; else to the one the tag would choose.
//! - **Whatever shows or chooses a window ends it at once**, at whichever step:
//!   - a new window on the tags in view (a dialog of a hidden window too) gets the focus as it
//!     would have without this;
//!   - a window that is given the focus (an accepted activation request, which is also how a
//!     notification's action arrives, or the AI's "focus window");
//!   - viewing or toggling a tag, and showing a scratchpad;
//!   - a focus key (`Super+J`/`K`): the windows come back with the focus where it was, and
//!     the key steps from there the next time.
//! - **What does not end it:** a window that only asks for attention (it is marked urgent, as
//!   always), a window that opens on a tag not in view, closing windows, layer surfaces (the
//!   launcher, the chat panel, notifications), X11 override-redirect windows, and the session
//!   lock or Privacy Blackout, which lie above all of this and are not affected by it.
//! - **A reload** saves the windows and the selected tags as always, with the window that had
//!   the focus before ([`CompositorCore::focus_to_restore`]), and the new compositor starts by
//!   showing them: the state is not kept.
//!
//! # Research (Rule #0; see `ATTRIBUTION.md`), upstream sources read 2026-12-30
//! - **`KWin`** (`src/workspace.cpp`: `setShowingDesktop`, `breaksShowingDesktop`,
//!   `addWaylandWindow`; `src/activation.cpp`: `activateWindow`; `src/window.cpp`:
//!   `setHiddenByShowDesktop`; GPL, behaviour only): one flag for the whole session; each
//!   window is *hidden by* it and keeps its state; a new managed window, activating a hidden
//!   one and a desktop switch end it; unmanaged (override-redirect) windows, docks and the
//!   desktop do not; on leaving, the window at the top of the focus chain is activated;
//!   hidden windows are skipped by input. Its "Minimize All" script is the other model, a
//!   state of every window, and is what loses the order of things.
//! - **Mutter** (`src/core/meta-workspace-manager.c`: `meta_workspace_manager_show_desktop`;
//!   `src/core/window.c`: `maybe_leave_show_desktop_mode`; GPL, behaviour only): the flag is
//!   per workspace; windows are "not showing" while it is set; mapping or activating a window
//!   leaves the mode, and then minimises every other window, so that the old arrangement is
//!   gone.
//! - **Awesome** (`lib/awful/tag.lua`: `awful.tag.viewnone`; GPL, behaviour only): a screen
//!   can view no tag at all, which shows its desktop; per screen, nothing about a client
//!   changes, and viewing a tag ends it.
//! - **Hyprland** (BSD-3-Clause), **sway** (MIT) and **niri** (GPL) have no such command.
//!   Their users move windows to a special workspace or the scratchpad, or switch to an empty
//!   workspace: the first two change every window, the third is a tag switch.
//! - **Standards (Rule #10):** `_NET_SHOWING_DESKTOP` (EWMH) is the X11 one, for pagers that
//!   are X11 clients; on Wayland there is only KDE's `org_kde_plasma_window_management`. Neither
//!   is offered here yet; the state is in [`trellis_proto::OutputState::show_desktop`] for the
//!   shell.
//!
//! Trellis takes `KWin`'s rules for what ends it and where the focus goes, because they are
//! what people know, and Awesome's model of the state (the output views no window, per
//! output), because in a tag-based window manager that is already a thing that exists and
//! restores itself. Mutter's minimising on the way out is not followed. The second step, with
//! the widgets gone as well, is Trellis's own. No code was copied.

use trellis_proto::ShowDesktop;

use super::CompositorCore;

/// An output that shows its desktop: how far, and who had the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DesktopView {
    /// [`ShowDesktop::Widgets`] or [`ShowDesktop::Wallpaper`]; never `Off`.
    step: ShowDesktop,
    /// The window that had the focus when the windows went out of view.
    focus_before: Option<u64>,
}

impl DesktopView {
    /// How far the desktop is shown.
    pub(super) const fn step(self) -> ShowDesktop {
        self.step
    }
}

impl CompositorCore {
    /// How far `output` is showing its desktop; `Off` for an unknown output.
    #[must_use]
    pub fn show_desktop(&self, output: &str) -> ShowDesktop {
        self.outputs
            .get(output)
            .and_then(|out| out.desktop)
            .map_or(ShowDesktop::Off, |view| view.step)
    }

    /// A new press of the key, or the same asked for by other means: gets the windows of the
    /// focused output out of the way so that the widgets can be seen, or, at whichever step
    /// the output is, shows them again. Returns the step it is at now, or `None` without an
    /// output.
    pub fn toggle_show_desktop(&mut self) -> Option<ShowDesktop> {
        let name = self.focused_output.as_deref()?;
        let next = match self.show_desktop(name) {
            ShowDesktop::Off => ShowDesktop::Widgets,
            ShowDesktop::Widgets | ShowDesktop::Wallpaper => ShowDesktop::Off,
        };
        self.show_desktop_at(next)
    }

    /// A further tap while the key's modifiers are held: takes the focused output one step on,
    /// round and round (see the module docs). Returns the step it is at now, or `None` without
    /// an output.
    pub fn step_show_desktop(&mut self) -> Option<ShowDesktop> {
        let name = self.focused_output.as_deref()?;
        self.show_desktop_at(self.show_desktop(name).next())
    }

    /// Takes the focused output to `next`.
    fn show_desktop_at(&mut self, next: ShowDesktop) -> Option<ShowDesktop> {
        let name = self.focused_output.clone()?;
        if next == ShowDesktop::Off {
            let _ = self.end_show_desktop(&name);
            return Some(next);
        }
        let focused = self
            .focused_window
            .filter(|id| self.windows.get(id).is_some_and(|w| w.output == name));
        let out = self.outputs.get_mut(&name)?;
        let focus_before = out.desktop.map_or(focused, |view| view.focus_before);
        out.desktop = Some(DesktopView {
            step: next,
            focus_before,
        });
        if focused.is_some() {
            // Not through `focus_window`: the history must still end with this window.
            self.focused_window = None;
        }
        Some(next)
    }

    /// Shows the windows of `output` again and gives the focus back, unless a window of another
    /// output has it by now. Returns whether the output was showing its desktop.
    pub fn end_show_desktop(&mut self, output: &str) -> bool {
        let Some(view) = self.leave_show_desktop(output) else {
            return false;
        };
        if self.focused_window.is_none() && self.focused_output.as_deref() == Some(output) {
            let back = view
                .focus_before
                .filter(|&id| self.is_window_visible_on(id, output))
                .or_else(|| {
                    // Nobody had it, and nobody gets it; a window that is gone leaves it to
                    // the one its tag would choose.
                    view.focus_before?;
                    self.preferred_visible_window_on(output)
                });
            if back.is_some() {
                self.focus_window(back);
            }
        }
        self.relayout_all();
        true
    }

    /// The window that has the focus, or will have it again when the focused output stops
    /// showing its desktop: what a reload has to remember as focused.
    #[must_use]
    pub fn focus_to_restore(&self) -> Option<u64> {
        self.focused_window.or_else(|| {
            let out = self.outputs.get(self.focused_output.as_deref()?)?;
            out.desktop?
                .focus_before
                .filter(|id| self.windows.contains_key(id))
        })
    }

    /// Shows the windows of `output` again and leaves the focus to the caller, who is about to
    /// give it to a window. Returns what was the case.
    pub(super) fn leave_show_desktop(&mut self, output: &str) -> Option<DesktopView> {
        self.outputs.get_mut(output)?.desktop.take()
    }

    /// The same for the focused output.
    pub(super) fn end_show_desktop_in_focus(&mut self) -> bool {
        self.focused_output
            .clone()
            .is_some_and(|name| self.end_show_desktop(&name))
    }
}

#[cfg(test)]
mod tests;
