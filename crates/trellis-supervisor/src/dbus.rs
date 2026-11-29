//! Live `FreeDesktop` system D-Bus plumbing (`zbus`) for `systemd-logind`, `UPower`, and
//! `power-profiles-daemon`.
//!
//! # Responsibilities
//! - **`org.freedesktop.login1.Manager`:** Holds a persistent `Inhibit("sleep", ..., "delay")`
//!   file descriptor and subscribes to `PrepareForSleep(bool)` to drive
//!   [`trellis_proto::SleepLockMachine`] through [`SupervisorBroker::handle_sleep_lock_event`],
//!   enforcing immediate Privacy Blackout severance and zero-flash lock sequencing.
//! - **`org.freedesktop.UPower`:** Streams battery charge, charging status, AC power, and
//!   laptop lid state into the reactive State Graph (`power.*`).
//! - **`org.freedesktop.UPower.PowerProfiles` / `net.hadess.PowerProfiles`:** Streams the
//!   active thermal/power profile (`power-saver`, `balanced`, `performance`).
//!
//! All state-mapping helpers ([`map_upower_battery_state`], [`map_power_profile`],
//! [`normalize_battery_pct`]) are pure functions tested without D-Bus. If the system bus
//! is unavailable (e.g., containers or isolated CI sandboxes), [`spawn_system_bus_bridge`]
//! degrades gracefully and records a structured health event without terminating the broker.

use std::time::Duration;

use futures_util::StreamExt as _;
use tracing::{debug, info, warn};
use trellis_proto::{
    BatteryStatus, HealthSeverity, PowerProfile, SleepLockDirective, SleepLockEvent,
};
use zbus::zvariant::OwnedFd;
use zbus::{Connection, proxy};

use crate::broker::SupervisorBroker;

/// Fail-closed delay safety timeout (4 seconds, below systemd's 5-second `InhibitDelayMaxSec`).
///
/// Ensures a missing or crashed locker never stalls suspend while Privacy Blackout stays
/// strictly engaged.
pub const SLEEP_LOCK_DELAY_TIMEOUT: Duration = Duration::from_secs(4);

/// Maps a `FreeDesktop` `org.freedesktop.UPower.Device.State` integer to [`BatteryStatus`].
///
/// Per the `UPower` D-Bus specification:
/// - `1`: Charging
/// - `2`: Discharging
/// - `3`: Empty (represented as [`BatteryStatus::Discharging`])
/// - `4`: Fully charged
/// - `5`: Pending charge (represented as [`BatteryStatus::NotCharging`])
/// - `6`: Pending discharge (represented as [`BatteryStatus::NotCharging`])
#[must_use]
pub const fn map_upower_battery_state(state: u32) -> BatteryStatus {
    match state {
        1 => BatteryStatus::Charging,
        2 | 3 => BatteryStatus::Discharging,
        4 => BatteryStatus::Full,
        5 | 6 => BatteryStatus::NotCharging,
        _ => BatteryStatus::Unknown,
    }
}

/// Maps a `power-profiles-daemon` `ActiveProfile` string to [`PowerProfile`].
#[must_use]
pub fn map_power_profile(raw: &str) -> PowerProfile {
    match raw.trim() {
        "power-saver" => PowerProfile::PowerSaver,
        "performance" => PowerProfile::Performance,
        _ => PowerProfile::Balanced,
    }
}

/// Converts a raw `UPower` floating-point battery percentage into a clamped `0..=100` integer.
///
/// Returns `None` when no battery is present (`is_present == false`) or when `pct` is
/// non-finite (`NaN`/`±inf`) or negative.
#[must_use]
pub fn normalize_battery_pct(pct: f64, is_present: bool) -> Option<u8> {
    if !is_present || !pct.is_finite() || pct < 0.0 {
        return None;
    }
    let clamped = pct.clamp(0.0, 100.0).round();
    format!("{clamped:.0}").parse::<u8>().ok()
}

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    #[zbus(property)]
    fn on_battery(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn lid_is_closed(&self) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait UPowerDevice {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;

    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles"
)]
trait UPowerPowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
}

#[proxy(
    interface = "net.hadess.PowerProfiles",
    default_service = "net.hadess.PowerProfiles",
    default_path = "/net/hadess/PowerProfiles"
)]
trait LegacyPowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
}

/// Spawns the live `FreeDesktop` system-bus bridge (`systemd-logind`, `UPower`, and
/// `power-profiles-daemon`) connected to `broker`.
///
/// Degrades gracefully if the system D-Bus is unavailable in the current environment.
#[must_use]
pub fn spawn_system_bus_bridge(broker: SupervisorBroker) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let conn = match Connection::system().await {
            Ok(c) => c,
            Err(err) => {
                info!(error = %err, "system D-Bus unavailable; running without logind/UPower bridge");
                let _ = broker
                    .record_health(
                        "dbus",
                        HealthSeverity::Info,
                        format!("system D-Bus unavailable (plumbing disabled): {err}"),
                    )
                    .await;
                return;
            }
        };

        info!("connected to system D-Bus; starting logind, UPower, and power-profiles bridges");
        let logind_task = tokio::spawn(run_logind_sleep_lock_loop(conn.clone(), broker.clone()));
        let upower_task = tokio::spawn(run_upower_loop(conn.clone(), broker.clone()));
        let profiles_task = tokio::spawn(run_power_profiles_loop(conn, broker));

        let _ = tokio::join!(logind_task, upower_task, profiles_task);
    })
}

async fn acquire_delay_inhibitor(proxy: &Login1ManagerProxy<'_>) -> Option<OwnedFd> {
    match proxy
        .inhibit(
            "sleep",
            "trellis-supervisor",
            "Lock session and engage Privacy Blackout before suspend",
            "delay",
        )
        .await
    {
        Ok(fd) => Some(fd),
        Err(err) => {
            warn!(error = %err, "failed to acquire systemd-logind sleep delay inhibitor");
            None
        }
    }
}

async fn run_logind_sleep_lock_loop(conn: Connection, broker: SupervisorBroker) {
    let Ok(proxy) = Login1ManagerProxy::new(&conn).await else {
        warn!("could not construct org.freedesktop.login1.Manager proxy");
        return;
    };

    let mut inhibitor_fd: Option<OwnedFd> = acquire_delay_inhibitor(&proxy).await;
    if inhibitor_fd.is_some() {
        let _ = broker
            .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
            .await;
    }

    let Ok(mut stream) = proxy.receive_prepare_for_sleep().await else {
        warn!("failed subscribing to org.freedesktop.login1.Manager::PrepareForSleep");
        return;
    };

    while let Some(signal) = stream.next().await {
        let Ok(args) = signal.args() else {
            continue;
        };
        let going_to_sleep = args.start;
        debug!(going_to_sleep, "received systemd-logind PrepareForSleep");

        let directives = broker
            .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep { going_to_sleep })
            .await;
        apply_inhibitor_directives(&proxy, &broker, &directives, &mut inhibitor_fd).await;

        if going_to_sleep && inhibitor_fd.is_some() {
            // Wait up to SLEEP_LOCK_DELAY_TIMEOUT for a locker commit; if none arrives,
            // fail closed (stay blacked-out/locked) and release the inhibitor FD cleanly.
            tokio::time::sleep(SLEEP_LOCK_DELAY_TIMEOUT).await;
            let timeout_dirs = broker
                .handle_sleep_lock_event(SleepLockEvent::DelayTimeoutExpired)
                .await;
            apply_inhibitor_directives(&proxy, &broker, &timeout_dirs, &mut inhibitor_fd).await;
        }
    }
}

async fn apply_inhibitor_directives(
    proxy: &Login1ManagerProxy<'_>,
    broker: &SupervisorBroker,
    directives: &[SleepLockDirective],
    inhibitor_fd: &mut Option<OwnedFd>,
) {
    for &directive in directives {
        match directive {
            SleepLockDirective::ReleaseSleepInhibitor => {
                if inhibitor_fd.take().is_some() {
                    debug!("released systemd-logind sleep delay inhibitor FD");
                }
            }
            SleepLockDirective::AcquireSleepInhibitor => {
                if inhibitor_fd.is_none() {
                    *inhibitor_fd = acquire_delay_inhibitor(proxy).await;
                    if inhibitor_fd.is_some() {
                        let _ = broker
                            .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
                            .await;
                    }
                }
            }
            SleepLockDirective::EngageScreenLockPrivacy
            | SleepLockDirective::ReleaseScreenLockPrivacy
            | SleepLockDirective::ActivateSessionLock
            | SleepLockDirective::DeactivateSessionLock => {}
        }
    }
}

async fn run_upower_loop(conn: Connection, broker: SupervisorBroker) {
    let Ok(upower) = UPowerProxy::new(&conn).await else {
        debug!("UPower D-Bus proxy unavailable");
        return;
    };
    let Ok(device) = UPowerDeviceProxy::new(&conn).await else {
        debug!("UPower DisplayDevice proxy unavailable");
        return;
    };

    let mut on_ac = !upower.on_battery().await.unwrap_or(false);
    let mut lid_closed = upower.lid_is_closed().await.unwrap_or(false);
    let mut is_present = device.is_present().await.unwrap_or(false);
    let mut pct_raw = device.percentage().await.unwrap_or(0.0);
    let mut status = map_upower_battery_state(device.state().await.unwrap_or(0));

    broker
        .update_upower_state(
            normalize_battery_pct(pct_raw, is_present),
            status,
            on_ac,
            lid_closed,
        )
        .await;

    let mut on_battery_stream = upower.receive_on_battery_changed().await;
    let mut lid_stream = upower.receive_lid_is_closed_changed().await;
    let mut pct_stream = device.receive_percentage_changed().await;
    let mut state_stream = device.receive_state_changed().await;
    let mut present_stream = device.receive_is_present_changed().await;

    loop {
        let updated = tokio::select! {
            Some(change) = on_battery_stream.next() => {
                change.get().await.is_ok_and(|val| {
                    on_ac = !val;
                    true
                })
            }
            Some(change) = lid_stream.next() => {
                change.get().await.is_ok_and(|val| {
                    lid_closed = val;
                    true
                })
            }
            Some(change) = pct_stream.next() => {
                change.get().await.is_ok_and(|val| {
                    pct_raw = val;
                    true
                })
            }
            Some(change) = state_stream.next() => {
                change.get().await.is_ok_and(|val| {
                    status = map_upower_battery_state(val);
                    true
                })
            }
            Some(change) = present_stream.next() => {
                change.get().await.is_ok_and(|val| {
                    is_present = val;
                    true
                })
            }
            else => break,
        };

        if updated {
            broker
                .update_upower_state(
                    normalize_battery_pct(pct_raw, is_present),
                    status,
                    on_ac,
                    lid_closed,
                )
                .await;
        }
    }
}

async fn run_power_profiles_loop(conn: Connection, broker: SupervisorBroker) {
    if let Ok(proxy) = UPowerPowerProfilesProxy::new(&conn).await
        && let Ok(initial) = proxy.active_profile().await
    {
        broker
            .update_power_profile(map_power_profile(&initial))
            .await;
        let mut stream = proxy.receive_active_profile_changed().await;
        while let Some(change) = stream.next().await {
            if let Ok(raw) = change.get().await {
                broker.update_power_profile(map_power_profile(&raw)).await;
            }
        }
        return;
    }

    if let Ok(legacy) = LegacyPowerProfilesProxy::new(&conn).await
        && let Ok(initial) = legacy.active_profile().await
    {
        broker
            .update_power_profile(map_power_profile(&initial))
            .await;
        let mut stream = legacy.receive_active_profile_changed().await;
        while let Some(change) = stream.next().await {
            if let Ok(raw) = change.get().await {
                broker.update_power_profile(map_power_profile(&raw)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upower_state_mapping_covers_all_freedesktop_variants() {
        assert_eq!(map_upower_battery_state(0), BatteryStatus::Unknown);
        assert_eq!(map_upower_battery_state(1), BatteryStatus::Charging);
        assert_eq!(map_upower_battery_state(2), BatteryStatus::Discharging);
        assert_eq!(map_upower_battery_state(3), BatteryStatus::Discharging);
        assert_eq!(map_upower_battery_state(4), BatteryStatus::Full);
        assert_eq!(map_upower_battery_state(5), BatteryStatus::NotCharging);
        assert_eq!(map_upower_battery_state(6), BatteryStatus::NotCharging);
        assert_eq!(map_upower_battery_state(99), BatteryStatus::Unknown);
    }

    #[test]
    fn power_profile_mapping_handles_known_and_unknown_values() {
        assert_eq!(map_power_profile("power-saver"), PowerProfile::PowerSaver);
        assert_eq!(
            map_power_profile(" performance "),
            PowerProfile::Performance
        );
        assert_eq!(map_power_profile("balanced"), PowerProfile::Balanced);
        assert_eq!(map_power_profile("custom-unknown"), PowerProfile::Balanced);
    }

    #[test]
    fn battery_percentage_normalization_clamps_and_rejects_invalid_floats() {
        assert_eq!(normalize_battery_pct(75.4, true), Some(75));
        assert_eq!(normalize_battery_pct(75.6, true), Some(76));
        assert_eq!(normalize_battery_pct(140.0, true), Some(100));
        assert_eq!(normalize_battery_pct(0.0, true), Some(0));
        assert_eq!(normalize_battery_pct(-1.0, true), None);
        assert_eq!(normalize_battery_pct(f64::NAN, true), None);
        assert_eq!(normalize_battery_pct(f64::INFINITY, true), None);
        assert_eq!(normalize_battery_pct(80.0, false), None);
    }
}
