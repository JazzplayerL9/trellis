//! The two selections, shared between Wayland and X11 programs.
//!
//! - The **clipboard** (`wl_data_device`, X11 `CLIPBOARD`): what was copied on purpose.
//! - The **primary selection** (`zwp_primary_selection_v1`, X11 `PRIMARY`): the text selected
//!   last, pasted with the middle button.
//!
//! Both follow the same rules. A client is offered a selection only while it has the keyboard,
//! and an X11 program can read one only while an X11 window has it; nobody at all while the
//! session is locked. Who may set one is in `selection_policy`. Data goes straight from one
//! program to the other; the compositor does not keep any.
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

use smithay::input::Seat;
use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::reexports::x11rb::errors::ReplyOrIdError;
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
use smithay::xwayland::{X11Surface, X11Wm};
use tracing::{debug, warn};

use super::HeadlessWaylandState;

/// The most pastes that may wait for an X11 program at a time.
const MAX_PENDING_X11_SENDS: usize = 64;

/// The selections as far as X11 programs have a part in them.
#[derive(Debug, Default)]
pub struct X11Selections {
    /// Bounded queue of Wayland-client paste requests targeting an X11 clipboard owner,
    /// drained on the `XWayland` calloop thread inside [`crate::XWaylandRuntime::dispatch`]
    /// so [`HeadlessWaylandState`] stays `Send`.
    pub(crate) pending_sends: Vec<(SelectionTarget, String, OwnedFd)>,
    clipboard: X11Selection,
    primary: X11Selection,
}

/// What is needed to give X11 programs a selection from before a lock back.
#[derive(Debug, Default)]
struct X11Selection {
    /// The types of the last selection by a Wayland program, `None` if it was cleared.
    types: Option<Vec<String>>,
    /// An X11 program took the selection while the session was locked.
    taken_while_locked: bool,
}

impl X11Selections {
    const fn of(&mut self, ty: SelectionTarget) -> &mut X11Selection {
        match ty {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        }
    }
}

/// Offers `types` to X11 programs, or nothing.
///
/// Smithay only queues the request (`X11Wm::new_selection` in 0.7.0 does not flush), so without
/// other X11 traffic the X server did not know of the offer for a second and more, and a paste
/// found nothing. Restacking no windows changes nothing and flushes.
pub(super) fn offer_to_x11(
    xwm: &mut X11Wm,
    ty: SelectionTarget,
    types: Option<Vec<String>>,
) -> Result<(), ReplyOrIdError> {
    xwm.new_selection(ty, types)?;
    xwm.update_stacking_order_upwards(std::iter::empty::<&X11Surface>())?;
    Ok(())
}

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
            self.x11_selections.of(ty).taken_while_locked = true;
            return;
        }
        if ty == SelectionTarget::Clipboard {
            self.tell_keeper(false);
            if let Some(keeper) = &mut self.keeper {
                keeper.owns_clipboard = false;
                keeper.choice.a_program_copied();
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

    /// The session was unlocked: a selection that an X11 program took meanwhile is taken from it
    /// again. X11 programs get the one from before, or none if that was by an X11 program too,
    /// which can no longer deliver it.
    pub(super) fn settle_x11_selections(&mut self) {
        for ty in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
            let selection = self.x11_selections.of(ty);
            if !std::mem::take(&mut selection.taken_while_locked) {
                continue;
            }
            let types = selection.types.clone();
            let by_x11 = match ty {
                SelectionTarget::Clipboard => current_data_device_selection_userdata(&self.seat),
                SelectionTarget::Primary => current_primary_selection_userdata(&self.seat),
            }
            .is_some();
            self.on_x11_cleared_selection(ty);
            if let Some(xwm) = &mut self.xwm
                && let Err(err) = offer_to_x11(xwm, ty, types.filter(|_| !by_x11))
            {
                debug!(error = %err, selection = ?ty, "X11 programs kept a selection from the lock");
            }
        }
    }

    /// Whether the clipboard holds nothing. Smithay tells only when it is asked for the
    /// content, so this asks for a type that nobody has.
    pub(super) fn clipboard_is_empty(&self) -> bool {
        use smithay::wayland::selection::data_device::SelectionRequestError::NoSelection;
        let Ok(nowhere) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
            return false;
        };
        let nothing = "application/x-trellis-nothing".to_owned();
        matches!(
            request_data_device_client_selection(&self.seat, nothing, nowhere.into()),
            Err(NoSelection)
        )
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
        self.x11_selections.pending_sends.clear();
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
        let by_the_keeper = self.keeper.as_ref().is_some_and(|keeper| keeper.setting);
        let by_a_program = source.is_some() && !by_the_keeper;
        if ty == SelectionTarget::Clipboard {
            // An empty selection set by a program is a clear on purpose; one that is gone with
            // its program never comes through here.
            self.tell_keeper(source.is_none() && !by_the_keeper);
            if let Some(keeper) = &mut self.keeper {
                keeper.owns_clipboard = source.is_some() && by_the_keeper;
                if !by_the_keeper {
                    keeper.choice.a_program_copied();
                }
            }
        }
        // Only a real new copy (a source with content) lifts the post-blackout mask; clearing
        // the clipboard (`source == None`) must not.
        // Nor may the keeper's offer of what a closed program had copied: that is no copy by
        // the user.
        if ty == SelectionTarget::Clipboard && by_a_program {
            self.core.privacy_gate_mut().notify_user_clipboard_copy();
        }
        let mimes = source.map(|s| s.mime_types());
        self.x11_selections.of(ty).types.clone_from(&mimes);
        if !self.session_locked
            && self.x11_display.is_some()
            && let Some(ref mut xwm) = self.xwm
            && let Err(err) = offer_to_x11(xwm, ty, mimes)
        {
            debug!(error = %err, selection = ?ty, "failed forwarding a selection to X11Wm");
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
        if self.x11_selections.pending_sends.len() < MAX_PENDING_X11_SENDS {
            self.x11_selections.pending_sends.push((ty, mime_type, fd));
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
