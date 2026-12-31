//! Live `FreeDesktop` system D-Bus plumbing (`zbus`) for `systemd-logind`, `UPower`, and
//! `power-profiles-daemon`.
//!
//! # Responsibilities
//! - **`org.freedesktop.login1.Manager`:** Holds a persistent `Inhibit("sleep", ..., "delay")`
//!   file descriptor and subscribes to `PrepareForSleep(bool)` to drive
//!   [`trellis_proto::SleepLockMachine`] through [`SupervisorBroker::handle_sleep_lock_event`],
//!   enforcing immediate Privacy Blackout severance and zero-flash lock sequencing. The
//!   signal loop never blocks on the lock-commit timeout ([`drive_sleep_lock`]) and
//!   re-subscribes with backoff if the signal stream ends ([`run_logind_with_reconnect`]).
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

use futures_util::{Stream, StreamExt as _};
use tracing::{debug, info, warn};
use trellis_proto::{
    BatteryStatus, HealthSeverity, PowerProfile, SleepLockDirective, SleepLockEvent, SleepLockPhase,
};
use zbus::zvariant::OwnedFd;
use zbus::{Connection, proxy};

use crate::broker::{SleepLockStatus, SupervisorBroker};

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

/// Holder of the `systemd-logind` sleep `delay` inhibitor, abstracted so the sleep-lock
/// signal loop can be tested without a system bus.
pub trait SleepInhibitor {
    /// Tries to acquire the delay inhibitor; returns `true` if one is now held.
    fn acquire(&mut self) -> impl std::future::Future<Output = bool> + Send;
    /// Releases the inhibitor (closing the FD) if held; returns `true` if one was released.
    fn release(&mut self) -> bool;
    /// Returns `true` if an inhibitor is currently held.
    fn is_held(&self) -> bool;
    /// Launches the Wayland session locker before system suspend (`trellis-shell --lock`).
    fn activate_session_lock(&mut self) {}
}

/// Tells the compositor that a lock program is about to lock, so that a crash before that does
/// not leave the session open. Only if it is Trellis's: nobody else would take the file away.
fn announce_lock(runtime_dir: &std::path::Path) {
    use trellis_proto::stay_awake::{AwakeCommand, status_path, trigger_path};
    if !status_path(runtime_dir).exists() {
        return;
    }
    let text = format!("{}\n", AwakeCommand::WillLock.to_text());
    let path = trigger_path(runtime_dir);
    let written = trellis_proto::runtime_paths::write_private_atomic(&path, text.as_bytes());
    if let Err(err) = written {
        tracing::warn!(error = %err, "could not tell the compositor that a lock is coming");
    }
}

/// Production [`SleepInhibitor`] backed by `org.freedesktop.login1.Manager.Inhibit`.
struct LogindInhibitor {
    proxy: Login1ManagerProxy<'static>,
    fd: Option<OwnedFd>,
}

impl SleepInhibitor for LogindInhibitor {
    async fn acquire(&mut self) -> bool {
        if self.fd.is_none() {
            self.fd = acquire_delay_inhibitor(&self.proxy).await;
        }
        self.fd.is_some()
    }

    fn release(&mut self) -> bool {
        self.fd.take().is_some()
    }

    fn is_held(&self) -> bool {
        self.fd.is_some()
    }

    fn activate_session_lock(&mut self) {
        if let Ok(dir) = trellis_proto::runtime_paths::runtime_base_dir() {
            announce_lock(&dir);
        }
        let exe = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.join("trellis-shell")))
            .filter(|candidate| candidate.is_file());
        let mut cmd = exe.map_or_else(
            || std::process::Command::new("trellis-shell"),
            std::process::Command::new,
        );
        cmd.arg("--lock")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                tracing::info!(pid, "launched trellis-shell --lock before suspend");
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to spawn trellis-shell --lock on PrepareForSleep");
            }
        }
    }
}

/// Capped exponential reconnect policy for the `logind` signal subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogindReconnectPolicy {
    /// First reconnect delay.
    pub initial: Duration,
    /// Maximum reconnect delay.
    pub max: Duration,
    /// A subscription that lived at least this long resets the delay to `initial`.
    pub stable_after: Duration,
}

impl Default for LogindReconnectPolicy {
    fn default() -> Self {
        Self {
            initial: Duration::from_secs(1),
            max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
        }
    }
}

async fn run_logind_sleep_lock_loop(conn: Connection, broker: SupervisorBroker) {
    let mut first = Some(conn);
    run_logind_with_reconnect(
        &broker,
        move || {
            let reuse = first.take();
            async move {
                let conn = match reuse {
                    Some(conn) => conn,
                    None => Connection::system().await.ok()?,
                };
                let proxy = Login1ManagerProxy::new(&conn).await.ok()?;
                let signals = proxy.receive_prepare_for_sleep().await.ok()?;
                let starts = signals
                    .filter_map(|signal| async move { signal.args().ok().map(|args| args.start) });
                Some((
                    Box::pin(starts) as std::pin::Pin<Box<dyn Stream<Item = bool> + Send>>,
                    LogindInhibitor { proxy, fd: None },
                ))
            }
        },
        LogindReconnectPolicy::default(),
        SLEEP_LOCK_DELAY_TIMEOUT,
    )
    .await;
}

/// Runs [`drive_sleep_lock`] over subscriptions produced by `connect`, forever.
///
/// Re-subscribes with capped exponential backoff whenever the signal stream ends or `connect` fails, so a
/// `logind` / D-Bus restart does not silently leave suspend unprotected.
pub async fn run_logind_with_reconnect<C, Fut, S, I>(
    broker: &SupervisorBroker,
    mut connect: C,
    policy: LogindReconnectPolicy,
    delay_timeout: Duration,
) where
    C: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<(S, I)>>,
    S: Stream<Item = bool> + Unpin,
    I: SleepInhibitor,
{
    let mut delay = policy.initial;
    loop {
        let started = tokio::time::Instant::now();
        if let Some((signals, mut inhibitor)) = connect().await {
            drive_sleep_lock(broker, signals, &mut inhibitor, delay_timeout).await;
            // The subscription is gone: the FD is useless without PrepareForSleep events.
            if inhibitor.release() {
                debug!("released sleep delay inhibitor after logind signal stream ended");
            }
            let _ = broker
                .handle_sleep_lock_event(SleepLockEvent::InhibitorLost)
                .await;
            // logind (or the bus) restarted mid-suspend: the PrepareForSleep(false) that would
            // end the suspend phase was missed. Treat the reconnect as the resume so the phase
            // can't stay stuck (which would refuse every later privacy clear).
            let phase = broker.subscribe_sleep_lock().borrow().phase;
            if matches!(
                phase,
                SleepLockPhase::LockingForSleep | SleepLockPhase::Suspended
            ) {
                let _ = broker
                    .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep {
                        going_to_sleep: false,
                    })
                    .await;
            }
            if started.elapsed() >= policy.stable_after {
                delay = policy.initial;
            }
            warn!(?delay, "logind PrepareForSleep stream ended; reconnecting");
            let _ = broker
                .record_health(
                    "dbus",
                    HealthSeverity::Warning,
                    format!(
                        "logind PrepareForSleep subscription lost; reconnecting in {} ms",
                        delay.as_millis()
                    ),
                )
                .await;
        } else {
            warn!(
                ?delay,
                "could not subscribe to logind PrepareForSleep; retrying"
            );
        }
        tokio::time::sleep(delay).await;
        delay = delay.saturating_mul(2).min(policy.max);
    }
}

/// Drives the sleep-lock state machine from `PrepareForSleep` booleans until `signals` ends.
///
/// Never blocks the signal loop: after `PrepareForSleep(true)` it races the next signal,
/// a lock-surface commit (observed through [`SupervisorBroker::subscribe_sleep_lock`]),
/// and the `delay_timeout` deadline in one `tokio::select!`. If the deadline fires while
/// still `LockingForSleep`, it fails closed (blackout stays engaged) and releases the
/// inhibitor so suspend is not stalled. Note: `trellis-comp` does not yet send
/// `LockSurfaceCommitted`, so in practice the timeout path is what releases the inhibitor.
pub async fn drive_sleep_lock<S, I>(
    broker: &SupervisorBroker,
    mut signals: S,
    inhibitor: &mut I,
    delay_timeout: Duration,
) where
    S: Stream<Item = bool> + Unpin,
    I: SleepInhibitor,
{
    let mut status_rx = broker.subscribe_sleep_lock();
    let initial = if inhibitor.acquire().await {
        SleepLockEvent::InhibitorAcquired
    } else {
        SleepLockEvent::InhibitorLost
    };
    let _ = broker.handle_sleep_lock_event(initial).await;
    let mut deadline: Option<tokio::time::Instant> = None;

    loop {
        tokio::select! {
            signal = signals.next() => {
                let Some(going_to_sleep) = signal else { break };
                debug!(going_to_sleep, "received systemd-logind PrepareForSleep");
                let directives = broker
                    .handle_sleep_lock_event(SleepLockEvent::PrepareForSleep { going_to_sleep })
                    .await;
                apply_inhibitor_directives(broker, &directives, inhibitor).await;
                deadline = (going_to_sleep
                    && inhibitor.is_held()
                    && broker.sleep_lock_status().phase == SleepLockPhase::LockingForSleep)
                    .then(|| tokio::time::Instant::now() + delay_timeout);
            }
            changed = status_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let status = *status_rx.borrow_and_update();
                if status.phase != SleepLockPhase::LockingForSleep {
                    deadline = None;
                }
                reconcile_inhibitor(broker, status, inhibitor).await;
            }
            () = sleep_until_opt(deadline) => {
                deadline = None;
                let timeout_dirs = broker
                    .handle_sleep_lock_event(SleepLockEvent::DelayTimeoutExpired)
                    .await;
                apply_inhibitor_directives(broker, &timeout_dirs, inhibitor).await;
            }
        }
    }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Aligns the real inhibitor with the machine after transitions driven by other callers
/// (lock-surface commit, compositor-initiated unlock).
async fn reconcile_inhibitor<I: SleepInhibitor>(
    broker: &SupervisorBroker,
    status: SleepLockStatus,
    inhibitor: &mut I,
) {
    if !status.inhibitor_held && inhibitor.release() {
        debug!("released sleep delay inhibitor after external sleep-lock transition");
    }
    let interactive = matches!(
        status.phase,
        SleepLockPhase::Unlocked | SleepLockPhase::Locked
    );
    if interactive && !status.inhibitor_held && !inhibitor.is_held() && inhibitor.acquire().await {
        let _ = broker
            .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
            .await;
    }
}

async fn apply_inhibitor_directives<I: SleepInhibitor>(
    broker: &SupervisorBroker,
    directives: &[SleepLockDirective],
    inhibitor: &mut I,
) {
    for &directive in directives {
        match directive {
            SleepLockDirective::ReleaseSleepInhibitor => {
                if inhibitor.release() {
                    debug!("released systemd-logind sleep delay inhibitor FD");
                }
            }
            SleepLockDirective::AcquireSleepInhibitor => {
                if !inhibitor.is_held() && inhibitor.acquire().await {
                    let _ = broker
                        .handle_sleep_lock_event(SleepLockEvent::InhibitorAcquired)
                        .await;
                }
            }
            SleepLockDirective::EngageScreenLockPrivacy
            | SleepLockDirective::ReleaseScreenLockPrivacy
            | SleepLockDirective::DeactivateSessionLock => {}
            SleepLockDirective::ActivateSessionLock => {
                inhibitor.activate_session_lock();
            }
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

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::mpsc;
    use trellis_proto::TrellisConfig;

    /// In-memory inhibitor: counts acquisitions/releases instead of calling logind.
    #[derive(Default)]
    struct FakeInhibitor {
        held: bool,
        acquired: Arc<AtomicUsize>,
        released: Arc<AtomicUsize>,
    }

    impl SleepInhibitor for FakeInhibitor {
        fn acquire(&mut self) -> impl std::future::Future<Output = bool> + Send {
            if !self.held {
                self.held = true;
                self.acquired.fetch_add(1, Ordering::SeqCst);
            }
            std::future::ready(true)
        }

        fn release(&mut self) -> bool {
            let was = self.held;
            if was {
                self.held = false;
                self.released.fetch_add(1, Ordering::SeqCst);
            }
            was
        }

        fn is_held(&self) -> bool {
            self.held
        }
    }

    fn channel_stream(rx: mpsc::UnboundedReceiver<bool>) -> impl Stream<Item = bool> + Unpin {
        Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|v| (v, rx))
        }))
    }

    async fn wait_until<F: Fn() -> bool>(cond: F) -> bool {
        for _ in 0..200 {
            if cond() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        false
    }

    #[tokio::test]
    async fn sleep_timeout_does_not_block_the_signal_loop() -> Result<(), Box<dyn std::error::Error>>
    {
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let released = Arc::new(AtomicUsize::new(0));
        let mut inhibitor = FakeInhibitor {
            released: Arc::clone(&released),
            ..FakeInhibitor::default()
        };
        let loop_broker = broker.clone();
        let task = tokio::spawn(async move {
            // A very long commit timeout: the old implementation slept through it.
            drive_sleep_lock(
                &loop_broker,
                channel_stream(rx),
                &mut inhibitor,
                Duration::from_secs(600),
            )
            .await;
        });

        assert!(wait_until(|| broker.sleep_lock_status().inhibitor_held).await);
        tx.send(true)?;
        assert!(
            wait_until(|| broker.sleep_lock_status().phase == SleepLockPhase::LockingForSleep)
                .await
        );
        // Resume arrives while the 600 s commit window is still open: it must be processed now.
        tx.send(false)?;
        assert!(
            wait_until(|| broker.sleep_lock_status().phase == SleepLockPhase::Locked).await,
            "resume signal must not wait for the lock-commit timeout"
        );
        assert!(
            broker.is_privacy_active().await,
            "blackout stays engaged after resume"
        );
        assert_eq!(released.load(Ordering::SeqCst), 0);
        drop(tx);
        tokio::time::timeout(Duration::from_secs(2), task).await??;
        Ok(())
    }

    #[tokio::test]
    async fn missing_lock_commit_fails_closed_and_external_commit_releases_early()
    -> Result<(), Box<dyn std::error::Error>> {
        // (1) No commit: the deadline fires, inhibitor released, blackout kept.
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let released = Arc::new(AtomicUsize::new(0));
        let mut inhibitor = FakeInhibitor {
            released: Arc::clone(&released),
            ..FakeInhibitor::default()
        };
        let b = broker.clone();
        let task = tokio::spawn(async move {
            drive_sleep_lock(
                &b,
                channel_stream(rx),
                &mut inhibitor,
                Duration::from_millis(20),
            )
            .await;
        });
        assert!(wait_until(|| broker.sleep_lock_status().inhibitor_held).await);
        tx.send(true)?;
        assert!(wait_until(|| released.load(Ordering::SeqCst) == 1).await);
        assert_eq!(broker.sleep_lock_status().phase, SleepLockPhase::Suspended);
        assert!(broker.is_privacy_active().await);
        drop(tx);
        tokio::time::timeout(Duration::from_secs(2), task).await??;

        // (2) A lock-surface commit from another caller releases the FD without waiting.
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let released = Arc::new(AtomicUsize::new(0));
        let mut inhibitor = FakeInhibitor {
            released: Arc::clone(&released),
            ..FakeInhibitor::default()
        };
        let b = broker.clone();
        let task = tokio::spawn(async move {
            drive_sleep_lock(
                &b,
                channel_stream(rx),
                &mut inhibitor,
                Duration::from_secs(600),
            )
            .await;
        });
        assert!(wait_until(|| broker.sleep_lock_status().inhibitor_held).await);
        tx.send(true)?;
        assert!(
            wait_until(|| broker.sleep_lock_status().phase == SleepLockPhase::LockingForSleep)
                .await
        );
        let _ = broker
            .handle_sleep_lock_event(SleepLockEvent::LockSurfaceCommitted)
            .await;
        assert!(wait_until(|| released.load(Ordering::SeqCst) == 1).await);
        drop(tx);
        tokio::time::timeout(Duration::from_secs(2), task).await??;
        Ok(())
    }

    #[tokio::test]
    async fn logind_restart_mid_suspend_does_not_leave_the_phase_stuck()
    -> Result<(), Box<dyn std::error::Error>> {
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let connects = Arc::new(AtomicUsize::new(0));
        let connects_in = Arc::clone(&connects);
        let b = broker.clone();
        let task = tokio::spawn(async move {
            run_logind_with_reconnect(
                &b,
                move || {
                    let n = connects_in.fetch_add(1, Ordering::SeqCst);
                    let stream: std::pin::Pin<Box<dyn Stream<Item = bool> + Send>> = if n == 0 {
                        // PrepareForSleep(true), then logind dies before PrepareForSleep(false).
                        Box::pin(futures_util::stream::iter([true]))
                    } else {
                        Box::pin(futures_util::stream::pending())
                    };
                    std::future::ready(Some((stream, FakeInhibitor::default())))
                },
                LogindReconnectPolicy {
                    initial: Duration::from_millis(5),
                    max: Duration::from_millis(20),
                    stable_after: Duration::from_secs(60),
                },
                Duration::from_secs(600),
            )
            .await;
        });
        let reconnected = wait_until(|| connects.load(Ordering::SeqCst) >= 2).await;
        let status = broker.sleep_lock_status();
        task.abort();
        assert!(reconnected, "must resubscribe after the stream ended");
        assert!(
            !matches!(
                status.phase,
                SleepLockPhase::LockingForSleep | SleepLockPhase::Suspended
            ),
            "a missed resume must not leave the machine mid-suspend: {:?}",
            status.phase
        );
        Ok(())
    }

    #[tokio::test]
    async fn ended_signal_stream_is_resubscribed_with_backoff()
    -> Result<(), Box<dyn std::error::Error>> {
        let broker = SupervisorBroker::new(TrellisConfig::default());
        let connects = Arc::new(AtomicUsize::new(0));
        let released = Arc::new(AtomicUsize::new(0));
        let (keep_tx, keep_rx) = mpsc::unbounded_channel::<bool>();
        let mut keep_rx = Some(keep_rx);
        let connects_in = Arc::clone(&connects);
        let released_in = Arc::clone(&released);
        let b = broker.clone();
        let task = tokio::spawn(async move {
            run_logind_with_reconnect(
                &b,
                move || {
                    let n = connects_in.fetch_add(1, Ordering::SeqCst);
                    let inhibitor = FakeInhibitor {
                        released: Arc::clone(&released_in),
                        ..FakeInhibitor::default()
                    };
                    let stream: std::pin::Pin<Box<dyn Stream<Item = bool> + Send>> = match n {
                        // First subscription: logind restarts, stream ends immediately.
                        0 => Box::pin(futures_util::stream::empty()),
                        // Second attempt: bus unavailable.
                        1 => return std::future::ready(None),
                        // Third: healthy long-lived subscription.
                        _ => match keep_rx.take() {
                            Some(rx) => Box::pin(channel_stream(rx)),
                            None => Box::pin(futures_util::stream::pending()),
                        },
                    };
                    std::future::ready(Some((stream, inhibitor)))
                },
                LogindReconnectPolicy {
                    initial: Duration::from_millis(5),
                    max: Duration::from_millis(20),
                    stable_after: Duration::from_secs(60),
                },
                Duration::from_secs(4),
            )
            .await;
        });

        assert!(wait_until(|| connects.load(Ordering::SeqCst) >= 3).await);
        // The FD from the dead subscription was dropped, not leaked.
        assert_eq!(released.load(Ordering::SeqCst), 1);
        // The healthy subscription drives the machine.
        keep_tx.send(true)?;
        assert!(
            wait_until(|| broker.sleep_lock_status().phase == SleepLockPhase::LockingForSleep)
                .await
        );
        assert_eq!(connects.load(Ordering::SeqCst), 3);
        task.abort();
        Ok(())
    }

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
