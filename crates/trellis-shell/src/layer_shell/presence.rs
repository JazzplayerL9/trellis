//! Whether somebody is at the computer, for the notifications: a card nobody could see waits
//! ([`Center::set_away`](crate::notify::Center::set_away)).
//!
//! The compositor tells through `ext-idle-notify-v1`. Input alone counts where it can (version 2):
//! a video or stay-awake keeps the screen on, but says nothing about who is in front of it.
//! Without the protocol the user counts as present, as before.

use smithay_client_toolkit::globals::GlobalData;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::{
    self, ExtIdleNotifierV1,
};

use super::LayerBarState;
use crate::notify::center::AWAY_AFTER;

/// See the module docs.
pub(super) struct Presence {
    notifier: Option<ExtIdleNotifierV1>,
    watched: Option<(wl_seat::WlSeat, ExtIdleNotificationV1)>,
    away: bool,
}

impl Presence {
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<LayerBarState>) -> Self {
        Self {
            notifier: globals.bind(qh, 1..=2, GlobalData).ok(),
            watched: None,
            away: false,
        }
    }

    /// Watches the first seat there is.
    pub(super) fn watch(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<LayerBarState>) {
        let (None, Some(notifier)) = (&self.watched, &self.notifier) else {
            return;
        };
        let after = u32::try_from(AWAY_AFTER.as_millis()).unwrap_or(u32::MAX);
        let idle = if notifier.version() >= 2 {
            notifier.get_input_idle_notification(after, seat, qh, GlobalData)
        } else {
            notifier.get_idle_notification(after, seat, qh, GlobalData)
        };
        self.watched = Some((seat.clone(), idle));
    }

    pub(super) fn seat_gone(&mut self, seat: &wl_seat::WlSeat) {
        if let Some((_, idle)) = self.watched.take_if(|(watched, _)| watched == seat) {
            idle.destroy();
            self.away = false;
        }
    }

    /// Nobody has touched anything for [`AWAY_AFTER`].
    pub(super) const fn is_away(&self) -> bool {
        self.away
    }
}

impl Dispatch<ExtIdleNotifierV1, GlobalData> for LayerBarState {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: ext_idle_notifier_v1::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, GlobalData> for LayerBarState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.presence.away = true,
            ext_idle_notification_v1::Event::Resumed => {
                state.presence.away = false;
                // Now, not at the next pass: a pause may follow within the same one.
                state.popups.somebody_came();
            }
            _ => {}
        }
    }
}
