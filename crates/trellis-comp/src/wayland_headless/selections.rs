//! The two selections, shared between Wayland and X11 programs.
//!
//! - The **clipboard** (`wl_data_device`, X11 `CLIPBOARD`): what was copied on purpose.
//! - The **primary selection** (`zwp_primary_selection_v1`, X11 `PRIMARY`): the text selected
//!   last, pasted with the middle button.
//!
//! Both follow the same rules. A client is offered a selection only while it has the keyboard,
//! and an X11 program can read one only while an X11 window has it; nobody but the lock screen
//! while the session is locked. Data goes straight from one program to the other; the
//! compositor does not keep any.
//!
//! One rule differs: copying lifts the mask that Privacy Blackout leaves on the clipboard for
//! the AI ([`crate::PrivacyGate`]); selecting text does not, as it happens by accident all the
//! time.
//!
//! # Research (Rule #5; see `ATTRIBUTION.md`), read 2026-12-25
//! **primary-selection-unstable-v1** (MIT) is a copy of the clipboard protocol with the same
//! focus rule. **Smithay** 0.7 (MIT) implements both and the `XWayland` side; **anvil** wires
//! them alike.

use std::os::unix::io::OwnedFd;

use smithay::delegate_primary_selection;
use smithay::input::Seat;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_focus, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, clear_primary_selection,
    current_primary_selection_userdata, request_primary_client_selection, set_primary_focus,
    set_primary_selection,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use tracing::{debug, warn};

use super::HeadlessWaylandState;

/// The most pastes that may wait for an X11 program at a time.
const MAX_PENDING_X11_SENDS: usize = 64;

/// Offers both selections to `client`, which got the keyboard, and to nobody else.
pub(super) fn set_selection_focus(
    display: &DisplayHandle,
    seat: &Seat<HeadlessWaylandState>,
    client: Option<Client>,
) {
    set_data_device_focus(display, seat, client.clone());
    set_primary_focus(display, seat, client);
}

impl HeadlessWaylandState {
    /// Returns `true` when the session is unlocked and the currently focused window is a
    /// managed `XWayland` client (used to focus-gate X11 selection reads).
    pub(crate) fn is_focused_window_x11(&self) -> bool {
        if self.session_locked {
            return false;
        }
        let Some(focused_id) = self.core.export_wm_state().focused_window_id else {
            return false;
        };
        self.x11_windows
            .values()
            .any(|x| !x.override_redirect && x.window_id == Some(focused_id))
    }

    /// Publishes an X11 selection to native Wayland clients.
    pub(crate) fn on_x11_new_selection(&mut self, ty: SelectionTarget, mime_types: Vec<String>) {
        if self.session_locked {
            return;
        }
        if ty == SelectionTarget::Clipboard {
            self.tell_keeper(false);
            if let Some(keeper) = &mut self.keeper {
                keeper.owns_clipboard = false;
            }
        }
        let (display, seat) = (&self.display_handle, &self.seat);
        match ty {
            SelectionTarget::Clipboard => {
                if !mime_types.is_empty() {
                    self.core.privacy_gate_mut().notify_user_clipboard_copy();
                }
                set_data_device_selection(display, seat, mime_types, ());
            }
            SelectionTarget::Primary => set_primary_selection(display, seat, mime_types, ()),
        }
    }

    /// Clears a Wayland selection only if it is currently owned by the `XWayland` bridge.
    pub(crate) fn on_x11_cleared_selection(&self, ty: SelectionTarget) {
        let (display, seat) = (&self.display_handle, &self.seat);
        match ty {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(seat).is_some() {
                    clear_data_device_selection(display, seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(seat).is_some() {
                    clear_primary_selection(display, seat);
                }
            }
        }
    }

    /// Streams the active native Wayland client's selection into an X11 requester's `fd`.
    pub(crate) fn on_x11_send_selection(
        &self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        if !self.is_focused_window_x11() {
            return;
        }
        let sent = match ty {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd)
                    .map_err(|err| err.to_string())
            }
            SelectionTarget::Primary => request_primary_client_selection(&self.seat, mime_type, fd)
                .map_err(|err| err.to_string()),
        };
        if let Err(err) = sent {
            debug!(error = %err, selection = ?ty, "failed forwarding a Wayland selection to X11");
        }
    }

    /// Drops any pending Wayland→X11 transfer FDs and clears any X11-owned Wayland selection.
    pub(crate) fn on_x11_disconnected_selection(&mut self) {
        self.pending_x11_selection_sends.clear();
        self.on_x11_cleared_selection(SelectionTarget::Clipboard);
        self.on_x11_cleared_selection(SelectionTarget::Primary);
    }
}

impl SelectionHandler for HeadlessWaylandState {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        let by_a_program = source
            .as_ref()
            .is_some_and(super::clipboard_keeper::is_a_programs_copy);
        if ty == SelectionTarget::Clipboard {
            // An empty selection set by a program is a clear on purpose; one that is gone with
            // its program never comes through here.
            self.tell_keeper(source.is_none());
            if let Some(keeper) = &mut self.keeper {
                keeper.owns_clipboard = source.is_some() && !by_a_program;
            }
        }
        // Only a real new copy (a source with content) lifts the post-blackout mask; clearing
        // the clipboard (`source == None`) must not.
        // Nor may the keeper's offer of what a closed program had copied: that is no copy by
        // the user. Anything not known to be a program's counts as the keeper's.
        if ty == SelectionTarget::Clipboard && by_a_program {
            self.core.privacy_gate_mut().notify_user_clipboard_copy();
        }
        if !self.session_locked
            && self.x11_display.is_some()
            && let Some(ref mut xwm) = self.xwm
        {
            let mimes = source.map(|s| s.mime_types());
            if let Err(err) = xwm.new_selection(ty, mimes) {
                debug!(error = %err, selection = ?ty, "failed forwarding a selection to X11Wm");
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &Self::SelectionUserData,
    ) {
        if self.session_locked || self.x11_display.is_none() || self.xwm.is_none() {
            return;
        }
        if self.pending_x11_selection_sends.len() < MAX_PENDING_X11_SENDS {
            self.pending_x11_selection_sends.push((ty, mime_type, fd));
        } else {
            warn!("dropping Wayland->X11 selection request: pending queue full");
        }
    }
}

impl PrimarySelectionHandler for HeadlessWaylandState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}
delegate_primary_selection!(HeadlessWaylandState);
