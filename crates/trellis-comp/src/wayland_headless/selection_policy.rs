//! Who may change the clipboard and the primary selection, and when.
//!
//! Smithay asks nobody before it follows a request; this module stands in front of it. A
//! request that is let through goes on to Smithay unchanged; one that is not is dropped, and
//! its source is told that it was cancelled, as if another copy had come right after it.
//!
//! # Rules
//! - **Locked:** nobody sets a selection or starts a drag, the lock screen included, and nobody
//!   is offered one ([`super::HeadlessWaylandState::sync_keyboard_focus`] gives the selection
//!   to no client then). X11 programs share their own clipboard inside `XWayland`, where the
//!   compositor cannot stop them; what one of them copied while locked does not come out, and
//!   at the end of the lock the clipboard is the one from before again, for them too.
//! - **The keeper replaces nothing by itself** ([`Choice`]): it may fill an empty clipboard and
//!   change what it offers itself. Anything else only because the user chose an entry in the
//!   list a moment ago. Otherwise a copy made in the instant between the end of a program and
//!   the keeper's offer would be replaced by the older one.
//! - Everybody else as in Smithay: a program needs the keyboard to copy.

use std::time::{Duration, Instant};

use smithay::reexports::wayland_protocols::ext::data_control::v1::server::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use smithay::reexports::wayland_protocols::ext::data_control::v1::server::ext_data_control_manager_v1::ExtDataControlManagerV1;
use smithay::reexports::wayland_protocols::ext::data_control::v1::server::ext_data_control_source_v1::ExtDataControlSourceV1;
use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1;
use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::zwp_primary_selection_device_v1::{
    self, ZwpPrimarySelectionDeviceV1,
};
use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1;
use smithay::reexports::wayland_server::protocol::wl_data_device::{self, WlDataDevice};
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::WlDataDeviceManager;
use smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, delegate_dispatch, delegate_global_dispatch,
};
use smithay::wayland::selection::data_device::{
    DataDeviceState, DataDeviceUserData, DataSourceUserData,
};
use smithay::wayland::selection::ext_data_control::{
    DataControlState, ExtDataControlDeviceUserData, ExtDataControlManagerGlobalData,
    ExtDataControlManagerUserData, ExtDataControlSourceUserData,
};
use smithay::wayland::selection::primary_selection::{
    PrimaryDeviceManagerGlobalData, PrimaryDeviceUserData, PrimarySelectionState,
    PrimarySourceUserData,
};
use tracing::debug;

use super::HeadlessWaylandState;

/// How long after the window with the list closed by itself its choice may still arrive.
pub(super) const AFTER_WINDOW: Duration = Duration::from_secs(1);

/// As [`AFTER_WINDOW`], for the shortcut that was let go: the keeper may be busy reading.
pub(super) const AFTER_SHORTCUT: Duration = Duration::from_secs(5);

/// Whether the user is choosing what the clipboard holds, so that the keeper may replace it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Choice {
    /// No.
    #[default]
    None,
    /// The list is open.
    Open,
    /// It was chosen; the keeper's next change is that, if it comes before this moment and
    /// before any program copies.
    Until(Instant),
}

impl Choice {
    /// Whether a change by the keeper at `now` is the user's, and used up with it.
    pub(super) fn take(&mut self, now: Instant) -> bool {
        match *self {
            Self::None => false,
            Self::Open => true,
            Self::Until(end) => {
                *self = Self::None;
                now < end
            }
        }
    }

    /// A program copied: what the user chose before is out of date.
    pub(super) const fn a_program_copied(&mut self) {
        if matches!(self, Self::Until(_)) {
            *self = Self::None;
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ExtDataControlDeviceUserData> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ExtDataControlDeviceV1,
        request: ext_data_control_device_v1::Request,
        data: &ExtDataControlDeviceUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_data_control_device_v1::Request::SetSelection { source } = &request
            && !state.keeper_may_set_the_clipboard()
        {
            debug!("the clipboard keeper came too late; the clipboard stays as it is");
            if let Some(source) = source {
                source.cancelled();
            }
            return;
        }
        state.keeper_is_setting(true);
        <DataControlState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, dh, data_init,
        );
        state.keeper_is_setting(false);
    }
}

impl Dispatch<WlDataDevice, DataDeviceUserData> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &WlDataDevice,
        request: wl_data_device::Request,
        data: &DataDeviceUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if state.is_session_locked()
            && let wl_data_device::Request::SetSelection { source, .. }
            | wl_data_device::Request::StartDrag { source, .. } = &request
        {
            if let Some(source) = source {
                source.cancelled();
            }
            return;
        }
        <DataDeviceState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, dh, data_init,
        );
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, PrimaryDeviceUserData> for HeadlessWaylandState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwpPrimarySelectionDeviceV1,
        request: zwp_primary_selection_device_v1::Request,
        data: &PrimaryDeviceUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if state.is_session_locked()
            && let zwp_primary_selection_device_v1::Request::SetSelection { source, .. } = &request
        {
            if let Some(source) = source {
                source.cancelled();
            }
            return;
        }
        <PrimarySelectionState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, dh, data_init,
        );
    }
}

// Everything else about the three protocols is Smithay's, as its `delegate_*` macros have it.
delegate_global_dispatch!(HeadlessWaylandState: [ExtDataControlManagerV1: ExtDataControlManagerGlobalData] => DataControlState);
delegate_dispatch!(HeadlessWaylandState: [ExtDataControlManagerV1: ExtDataControlManagerUserData] => DataControlState);
delegate_dispatch!(HeadlessWaylandState: [ExtDataControlSourceV1: ExtDataControlSourceUserData] => DataControlState);
delegate_global_dispatch!(HeadlessWaylandState: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(HeadlessWaylandState: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(HeadlessWaylandState: [WlDataSource: DataSourceUserData] => DataDeviceState);
delegate_global_dispatch!(HeadlessWaylandState: [ZwpPrimarySelectionDeviceManagerV1: PrimaryDeviceManagerGlobalData] => PrimarySelectionState);
delegate_dispatch!(HeadlessWaylandState: [ZwpPrimarySelectionDeviceManagerV1: ()] => PrimarySelectionState);
delegate_dispatch!(HeadlessWaylandState: [ZwpPrimarySelectionSourceV1: PrimarySourceUserData] => PrimarySelectionState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_counts_once_and_not_after_a_newer_copy_or_too_late() {
        let now = Instant::now();
        let soon = Choice::Until(now + AFTER_WINDOW);
        let mut choice = Choice::default();
        assert!(!choice.take(now));
        // While the list is open entries can be dropped one after another.
        choice = Choice::Open;
        assert!(choice.take(now) && choice.take(now));
        choice.a_program_copied();
        assert!(choice.take(now), "the user chooses after that copy");
        choice = soon;
        assert!(choice.take(now));
        assert!(!choice.take(now), "used twice");
        choice = soon;
        assert!(!choice.take(now + AFTER_WINDOW), "too late");
        choice = soon;
        choice.a_program_copied();
        assert!(!choice.take(now), "a newer copy was replaced");
    }
}
