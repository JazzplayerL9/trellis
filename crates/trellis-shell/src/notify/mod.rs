//! The desktop's notifications.
//!
//! The crate `trellis-notify` (all of it, under its names from before) and [`card_ui`], the
//! layout, drawing and hit-testing of the popup stack. The Wayland surfaces live in
//! [`crate::layer_shell`].
//!
//! The compositor draws no layer surface while the session is locked, so the moment until the
//! shell hears about the lock shows nothing either.

pub mod card_ui;

pub use trellis_notify::*;

use crate::tray::icon::IconSearch;

/// Starts the notification service as `trellis-shell`; see [`trellis_notify::spawn`].
#[must_use]
pub fn spawn_on(
    address: Option<String>,
    icons: IconSearch,
    clock: Clock,
    on_change: impl Fn() + Send + Sync + 'static,
) -> NotifyHandle {
    let info = ServerInfo {
        name: "trellis-shell",
        vendor: "Trellis",
        version: env!("CARGO_PKG_VERSION"),
    };
    spawn(info, address, icons, clock, on_change)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use trellis_proto::notifications_config::{
        DEFAULT_NOTIFICATION_TIMEOUT_SECS, DEFAULT_NOTIFICATIONS_VISIBLE,
    };
    use trellis_test_support::PrivateBus;

    use super::center::{DEFAULT_TIMEOUT, DEFAULT_VISIBLE};
    use super::service::{BUS_NAME, OBJECT_PATH};
    use super::*;

    #[test]
    fn a_center_starts_with_the_defaults_of_the_settings_file() {
        assert_eq!(
            DEFAULT_TIMEOUT,
            Duration::from_secs(DEFAULT_NOTIFICATION_TIMEOUT_SECS.into())
        );
        assert_eq!(DEFAULT_VISIBLE, usize::from(DEFAULT_NOTIFICATIONS_VISIBLE));
    }

    #[tokio::test]
    async fn apps_are_told_that_trellis_shell_serves() -> Result<(), Box<dyn std::error::Error>> {
        let bus = PrivateBus::start("notify-name")?;
        let icons = IconSearch::new(Vec::new(), Vec::new(), None);
        let address = Some(bus.address().to_owned());
        let service = spawn_on(address, icons, monotonic_clock(), || {});
        for _ in 0..500 {
            if service.is_serving() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let app = zbus::connection::Builder::address(bus.address())?
            .build()
            .await?;
        let name = Some(BUS_NAME);
        let info = app
            .call_method(name, OBJECT_PATH, name, "GetServerInformation", &())
            .await?;
        assert_eq!(
            info.body()
                .deserialize::<(String, String, String, String)>()?,
            (
                "trellis-shell".to_owned(),
                "Trellis".to_owned(),
                env!("CARGO_PKG_VERSION").to_owned(),
                "1.2".to_owned()
            )
        );
        Ok(())
    }
}
