//! The battery valve: the `sleep` stay-awake level must never drain a laptop flat.
//!
//! While `trellis-awake sleep` blocks suspend and the lid switch, nothing else would put a
//! forgotten laptop (closed, in a bag) to sleep. So while that level is on *and* the battery is
//! discharging, Trellis warns at `[privacy] awake_battery_warn_pct` and, at
//! `awake_battery_release_pct`, turns stay-awake off, which releases the logind inhibitor.
//!
//! # Rules
//! - **Fail safe towards the user's choice:** no battery, an unreadable one, or a status other
//!   than "Discharging" never releases.
//! - **One way:** releasing sets the level to `off`. Plugging in never turns it back on, so a
//!   flaky charger cannot flap the inhibitor.
//! - **Confirmed:** a release needs [`RELEASE_CONFIRMATIONS`] low discharging readings in a row,
//!   [`CONFIRM_INTERVAL`] apart. A charger that drops out for a moment does not count.
//! - **One warning per descent:** the warning re-arms only when stay-awake is turned on again or
//!   the charge climbs more than [`WARN_REARM_MARGIN_PCT`] above the threshold.
//! - **Turning `sleep` on again below the release threshold** is allowed, but while the battery
//!   is discharging the valve warns and releases it again a few seconds later. On a charger it
//!   stays on. (`trellis-awake on`, which does not block sleep, is never touched.)
//!
//! # Where the numbers come from
//! `trellis-supervisor` publishes `UPower` data as `trellis_proto::PowerState`, but its link to
//! the compositor is publish-only (replies are drained unread) and it restarts with
//! `trellis-reload --shell`. A safety valve should not depend on another process or on D-Bus, so
//! this reads `/sys/class/power_supply` directly. Reading a battery can block on the embedded
//! controller, so each read runs on a short-lived thread and never on the frame loop. A read
//! without an answer after [`READ_TIMEOUT`] counts as unreadable and is tried again, with at
//! most [`MAX_READ_THREADS`] threads stuck at once.
//!
//! # Research (Rule #5)
//! - **Linux** `Documentation/ABI/testing/sysfs-class-power` (GPL-2.0, public ABI): `type`,
//!   `scope` (`Device` marks a stylus or mouse battery, which must not count), `present`,
//!   `status`, `capacity`, and `energy_full`/`charge_full`.
//! - **`UPower`** (`UPower.conf`, GPL-2.0-or-later, behaviour only): `PercentageLow` /
//!   `PercentageCritical` / `PercentageAction` as separate falling thresholds, judged only while
//!   discharging, and several batteries combined into one display device by energy.
//! - **systemd-logind** (`src/login/logind-button.c`, `button_recheck`, LGPL-2.1-or-later,
//!   behaviour only): the lid is rechecked for as long as it is closed, so releasing the block
//!   with the lid already shut lets the machine suspend.
//! - **KDE `PowerDevil`** and **GNOME `gsd-power`** (GPL-2.0-or-later, behaviour only): warn once
//!   per level crossed, then act at the critical level regardless of idle inhibitors.
//!
//! No code was copied from any of these projects.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tracing::warn;
use trellis_proto::config::PrivacyConfig;
use trellis_proto::stay_awake::AwakeBattery;

/// The kernel's power-supply class directory.
pub const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";
/// How often the battery is read while the `sleep` level is on.
pub const READ_INTERVAL: Duration = Duration::from_secs(20);
/// How soon a reading at or below the release threshold is checked again.
pub const CONFIRM_INTERVAL: Duration = Duration::from_secs(3);
/// How long a read may take before it counts as unreadable.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Read threads alive at once, counting abandoned ones the kernel has not let go of.
pub const MAX_READ_THREADS: usize = 3;
/// Consecutive low readings needed before the inhibitor is released.
pub const RELEASE_CONFIRMATIONS: u8 = 2;
/// How far above the warning threshold the charge must climb before it can warn again.
pub const WARN_REARM_MARGIN_PCT: u8 = 3;

/// The machine's battery at one moment (several batteries count as one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryReading {
    /// Charge, `0..=100`.
    pub pct: u8,
    /// Whether the machine is running it down.
    pub discharging: bool,
}

/// Reads the battery once; `None` when there is none or it cannot be read. May block, so it
/// always runs on a worker thread. Tests inject a fake.
pub type BatteryRead = Arc<dyn Fn() -> Option<BatteryReading> + Send + Sync>;

/// The configured thresholds; `0` disables one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BatteryRule {
    /// Warn at or below this charge.
    pub warn_pct: u8,
    /// Release the sleep inhibitor at or below this charge.
    pub release_pct: u8,
}

impl BatteryRule {
    /// The rule from the `[privacy]` settings.
    #[must_use]
    pub const fn from_config(privacy: &PrivacyConfig) -> Self {
        Self {
            warn_pct: privacy.awake_battery_warn_pct,
            release_pct: privacy.awake_battery_release_pct,
        }
    }

    /// Whether neither threshold is set.
    #[must_use]
    pub const fn is_disabled(self) -> bool {
        self.warn_pct == 0 && self.release_pct == 0
    }
}

/// Something the valve did, for the log and (later) a desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryEvent {
    /// The charge fell to the warning threshold.
    Low {
        /// Charge at the time.
        pct: u8,
    },
    /// The charge fell to the release threshold: stay-awake is now off.
    Released {
        /// Charge at the time.
        pct: u8,
    },
}

/// The pure decision: which event, if any, a reading causes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BatteryValve {
    warned: bool,
    low_readings: u8,
}

impl BatteryValve {
    /// Judges one reading taken while the `sleep` level is on.
    pub const fn observe(
        &mut self,
        rule: BatteryRule,
        reading: Option<BatteryReading>,
    ) -> Option<BatteryEvent> {
        let Some(BatteryReading { pct, discharging }) = reading else {
            self.low_readings = 0;
            return None;
        };
        if pct > rule.warn_pct.saturating_add(WARN_REARM_MARGIN_PCT) {
            self.warned = false;
        }
        if !discharging {
            self.low_readings = 0;
            return None;
        }
        if rule.release_pct > 0 && pct <= rule.release_pct {
            self.low_readings = self.low_readings.saturating_add(1);
            if self.low_readings >= RELEASE_CONFIRMATIONS {
                return Some(BatteryEvent::Released { pct });
            }
        } else {
            self.low_readings = 0;
        }
        if rule.warn_pct > 0 && pct <= rule.warn_pct && !self.warned {
            self.warned = true;
            return Some(BatteryEvent::Low { pct });
        }
        None
    }

    /// Whether the last reading was low enough to release and is waiting to be confirmed.
    #[must_use]
    pub const fn is_confirming(&self) -> bool {
        self.low_readings > 0
    }
}

/// Reads the battery while it matters and runs [`BatteryValve`] on each reading.
#[derive(Default)]
pub struct BatteryGuard {
    read: Option<BatteryRead>,
    /// The read being waited for, and when it started.
    in_flight: Option<(Receiver<Option<BatteryReading>>, Instant)>,
    /// Every read thread holds a clone, so the count says how many are alive.
    threads: Arc<()>,
    next_read: Option<Instant>,
    latest: Option<BatteryReading>,
    valve: BatteryValve,
    rule: BatteryRule,
    released_at: Option<u8>,
}

impl std::fmt::Debug for BatteryGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatteryGuard")
            .field("rule", &self.rule)
            .field("latest", &self.latest)
            .field("valve", &self.valve)
            .field("released_at", &self.released_at)
            .finish_non_exhaustive()
    }
}

impl BatteryGuard {
    /// Uses `read` from now on. Without a reader the valve never acts.
    pub fn set_reader(&mut self, read: BatteryRead) {
        self.read = Some(read);
        self.reset();
    }

    /// Applies the configured thresholds.
    pub const fn set_rule(&mut self, rule: BatteryRule) {
        self.rule = rule;
    }

    /// Forgets readings, warnings and the last release: stay-awake was just set by hand.
    pub fn reset(&mut self) {
        self.in_flight = None;
        self.next_read = None;
        self.latest = None;
        self.valve = BatteryValve::default();
        self.released_at = None;
    }

    /// Starts due reads and judges finished ones. `sleep_blocked` says whether the `sleep`
    /// level is on; while it is not, nothing is read.
    pub fn tick(&mut self, sleep_blocked: bool, now: Instant) -> Option<BatteryEvent> {
        if !sleep_blocked || self.rule.is_disabled() {
            self.in_flight = None;
            self.next_read = None;
            self.latest = None;
            return None;
        }
        let answer = self.in_flight.as_ref().map(|(rx, started)| {
            let late = now.saturating_duration_since(*started) >= READ_TIMEOUT;
            (rx.try_recv(), late)
        });
        let mut event = None;
        match answer {
            Some((Err(TryRecvError::Empty), false)) => return None,
            Some((result, late)) => {
                if late && result.is_err() {
                    warn!("reading the battery takes too long; trying again");
                }
                self.in_flight = None;
                self.latest = result.unwrap_or(None);
                event = self.valve.observe(self.rule, self.latest);
                let wait = if self.valve.is_confirming() {
                    CONFIRM_INTERVAL
                } else {
                    READ_INTERVAL
                };
                self.next_read = Some(now + wait);
            }
            None => {}
        }
        if let Some(BatteryEvent::Released { pct }) = event {
            self.reset();
            self.released_at = Some(pct);
        } else if self.in_flight.is_none() && self.next_read.is_none_or(|at| now >= at) {
            self.start_read(now);
        }
        event
    }

    fn start_read(&mut self, now: Instant) {
        self.next_read = Some(now + READ_INTERVAL);
        let Some(read) = self.read.clone() else {
            return;
        };
        if Arc::strong_count(&self.threads) > MAX_READ_THREADS {
            return;
        }
        let alive = Arc::clone(&self.threads);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("trellis-battery".to_owned())
            .spawn(move || {
                let _ = tx.send(read());
                drop(alive);
            });
        match spawned {
            Ok(_) => self.in_flight = Some((rx, now)),
            Err(err) => warn!(error = %err, "could not start the battery read thread"),
        }
    }

    /// The battery part of the status file.
    #[must_use]
    pub fn status(&self) -> AwakeBattery {
        let discharging = self.latest.is_some_and(|r| r.discharging);
        AwakeBattery {
            warn_pct: self.rule.warn_pct,
            release_pct: self.rule.release_pct,
            pct: self.latest.map(|r| r.pct),
            discharging,
            warning: self.valve.warned && discharging,
            released_at_pct: self.released_at,
        }
    }
}

/// The production reader, over [`POWER_SUPPLY_DIR`].
#[must_use]
pub fn sysfs_battery() -> BatteryRead {
    Arc::new(|| read_power_supplies(Path::new(POWER_SUPPLY_DIR)))
}

/// One attribute file, trimmed; `None` if it is missing or empty.
fn attribute(supply: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(supply.join(name)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Reads every system battery under `root` and combines them.
///
/// Peripheral batteries (`scope` = `Device`) and empty bays (`present` = `0`) are skipped.
/// Several batteries are weighted by `energy_full` (else `charge_full`) when all report it,
/// otherwise equally. The result is discharging when one battery is and none is charging.
///
/// Returns `None` without a battery, or if any system battery cannot be read: a guess must
/// never release the inhibitor.
#[must_use]
pub fn read_power_supplies(root: &Path) -> Option<BatteryReading> {
    struct Cell {
        pct: u64,
        energy: Option<u64>,
        charge: Option<u64>,
        status: String,
    }
    let mut cells = Vec::new();
    for entry in std::fs::read_dir(root).ok()? {
        let dir = entry.ok()?.path();
        if attribute(&dir, "type").as_deref() != Some("Battery")
            || attribute(&dir, "scope").as_deref() == Some("Device")
            || attribute(&dir, "present").as_deref() == Some("0")
        {
            continue;
        }
        let number = |name: &str| attribute(&dir, name)?.parse::<u64>().ok();
        cells.push(Cell {
            pct: number("capacity").filter(|pct| *pct <= 100)?,
            energy: number("energy_full").filter(|full| *full > 0),
            charge: number("charge_full").filter(|full| *full > 0),
            status: attribute(&dir, "status")?,
        });
    }
    let by_energy = cells.iter().all(|c| c.energy.is_some());
    let by_charge = cells.iter().all(|c| c.charge.is_some());
    let (mut weighted, mut total) = (0_u128, 0_u128);
    for cell in &cells {
        let weight = if by_energy {
            cell.energy
        } else if by_charge {
            cell.charge
        } else {
            None
        };
        let weight = u128::from(weight.unwrap_or(1));
        weighted += weight * u128::from(cell.pct);
        total += weight;
    }
    let pct = u8::try_from(weighted.checked_div(total)?).ok()?;
    let any = |status: &str| cells.iter().any(|c| c.status == status);
    Some(BatteryReading {
        pct,
        discharging: any("Discharging") && !any("Charging"),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const RULE: BatteryRule = BatteryRule {
        warn_pct: 15,
        release_pct: 10,
    };

    #[expect(clippy::unnecessary_wraps, reason = "readings are optional everywhere")]
    const fn on_battery(pct: u8) -> Option<BatteryReading> {
        Some(BatteryReading {
            pct,
            discharging: true,
        })
    }

    #[expect(clippy::unnecessary_wraps, reason = "readings are optional everywhere")]
    const fn plugged_in(pct: u8) -> Option<BatteryReading> {
        Some(BatteryReading {
            pct,
            discharging: false,
        })
    }

    #[test]
    fn a_descent_warns_once_and_releases_after_two_low_readings() {
        let mut valve = BatteryValve::default();
        let steps = [
            (on_battery(16), None),
            (on_battery(15), Some(BatteryEvent::Low { pct: 15 })),
            (on_battery(14), None),
            (on_battery(11), None),
            (on_battery(10), None),
            (on_battery(10), Some(BatteryEvent::Released { pct: 10 })),
        ];
        for (i, (reading, want)) in steps.into_iter().enumerate() {
            assert_eq!(valve.observe(RULE, reading), want, "step {i}");
        }
    }

    #[test]
    fn charging_unknown_or_missing_batteries_never_warn_or_release() {
        let mut valve = BatteryValve::default();
        for _ in 0..5 {
            assert_eq!(valve.observe(RULE, plugged_in(1)), None);
            assert_eq!(valve.observe(RULE, None), None);
        }
        assert_eq!(valve, BatteryValve::default());
    }

    #[test]
    fn a_toggling_charger_or_lost_reading_restarts_the_confirmation_and_never_warns_twice() {
        let mut valve = BatteryValve::default();
        assert_eq!(
            valve.observe(RULE, on_battery(9)),
            Some(BatteryEvent::Low { pct: 9 })
        );
        for _ in 0..5 {
            assert_eq!(valve.observe(RULE, plugged_in(9)), None);
            assert_eq!(valve.observe(RULE, on_battery(9)), None);
            assert!(valve.is_confirming());
            assert_eq!(valve.observe(RULE, None), None);
            assert!(!valve.is_confirming());
            assert_eq!(valve.observe(RULE, on_battery(9)), None);
        }
        // Climbing back over the release threshold restarts it too.
        assert_eq!(valve.observe(RULE, on_battery(11)), None);
        assert!(!valve.is_confirming());
    }

    #[test]
    fn the_warning_rearms_only_well_above_the_threshold() {
        let mut valve = BatteryValve::default();
        assert!(valve.observe(RULE, on_battery(15)).is_some());
        assert_eq!(valve.observe(RULE, plugged_in(18)), None);
        assert_eq!(valve.observe(RULE, on_battery(15)), None, "within margin");
        assert_eq!(valve.observe(RULE, plugged_in(19)), None);
        assert_eq!(
            valve.observe(RULE, on_battery(15)),
            Some(BatteryEvent::Low { pct: 15 })
        );
    }

    #[test]
    fn zero_disables_each_threshold_on_its_own() {
        let mut valve = BatteryValve::default();
        let warn_only = BatteryRule {
            warn_pct: 15,
            release_pct: 0,
        };
        assert!(valve.observe(warn_only, on_battery(0)).is_some());
        assert_eq!(valve.observe(warn_only, on_battery(0)), None);
        assert_eq!(valve.observe(warn_only, on_battery(0)), None);

        let mut valve = BatteryValve::default();
        let release_only = BatteryRule {
            warn_pct: 0,
            release_pct: 10,
        };
        assert_eq!(valve.observe(release_only, on_battery(0)), None);
        assert_eq!(
            valve.observe(release_only, on_battery(0)),
            Some(BatteryEvent::Released { pct: 0 })
        );
        assert!(!release_only.is_disabled() && !warn_only.is_disabled());
        assert!(BatteryRule::default().is_disabled());
    }

    /// Ticks `guard` at `now` until the read it started has been judged.
    fn settle(guard: &mut BatteryGuard, now: Instant) -> Option<BatteryEvent> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut event = guard.tick(true, now);
        while guard.in_flight.is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
            let next = guard.tick(true, now);
            event = event.or(next);
        }
        event
    }

    #[test]
    fn the_guard_reads_only_while_sleep_is_blocked_and_confirms_quickly() -> TestResult {
        let reading = Arc::new(Mutex::new((on_battery(9), 0_u32)));
        let source = Arc::clone(&reading);
        let mut guard = BatteryGuard::default();
        guard.set_reader(Arc::new(move || {
            let mut r = source.lock().ok()?;
            r.1 += 1;
            r.0
        }));
        guard.set_rule(RULE);
        let reads = || reading.lock().map(|r| r.1).map_err(|_| "poisoned");
        let t0 = Instant::now();
        assert_eq!(guard.tick(false, t0), None);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(reads()?, 0, "nothing is read while sleep is allowed");

        assert_eq!(settle(&mut guard, t0), Some(BatteryEvent::Low { pct: 9 }));
        assert!(guard.status().warning);
        assert_eq!(guard.status().pct, Some(9));
        assert_eq!(settle(&mut guard, t0), None);
        assert_eq!(reads()?, 1, "one read until the next is due");
        let t1 = t0 + CONFIRM_INTERVAL;
        assert_eq!(
            settle(&mut guard, t1),
            Some(BatteryEvent::Released { pct: 9 })
        );
        assert_eq!(reads()?, 2);
        assert_eq!(guard.tick(false, t1), None);
        assert_eq!(guard.status().released_at_pct, Some(9));
        assert!(!guard.status().warning);

        // Turned on again by hand below the threshold: same rule, from the start.
        guard.reset();
        assert_eq!(guard.status().released_at_pct, None);
        assert_eq!(settle(&mut guard, t1), Some(BatteryEvent::Low { pct: 9 }));
        assert_eq!(
            settle(&mut guard, t1 + CONFIRM_INTERVAL),
            Some(BatteryEvent::Released { pct: 9 })
        );
        // On a charger it stays on.
        guard.reset();
        reading.lock().map_err(|_| "poisoned")?.0 = plugged_in(9);
        for i in 0..4 {
            assert_eq!(settle(&mut guard, t1 + READ_INTERVAL * i), None);
        }
        Ok(())
    }

    #[test]
    fn a_stuck_read_is_given_up_and_retried_with_few_threads() -> TestResult {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&started);
        let mut guard = BatteryGuard::default();
        guard.set_rule(RULE);
        guard.set_reader(Arc::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // Blocks until the test drops `release`.
            let _ = gate.lock().map(|gate| gate.recv());
            None
        }));
        let t = Instant::now();
        guard.tick(true, t);
        let first = guard.in_flight.as_ref().ok_or("no read started")?.1;
        guard.tick(
            true,
            t + READ_TIMEOUT.saturating_sub(Duration::from_secs(1)),
        );
        assert_eq!(guard.in_flight.as_ref().map(|(_, at)| *at), Some(first));
        guard.tick(true, t + READ_TIMEOUT);
        assert!(guard.in_flight.is_none(), "given up");
        guard.tick(true, t + READ_TIMEOUT + READ_INTERVAL);
        assert!(guard.in_flight.is_some(), "and tried again");
        for minute in 2..20 {
            guard.tick(true, t + Duration::from_secs(60 * minute));
        }
        assert_eq!(Arc::strong_count(&guard.threads), MAX_READ_THREADS + 1);
        drop(release);
        Ok(())
    }

    #[test]
    fn a_guard_without_a_reader_or_with_a_dead_one_never_acts() {
        let mut guard = BatteryGuard::default();
        guard.set_rule(RULE);
        let t0 = Instant::now();
        assert_eq!(settle(&mut guard, t0), None);
        guard.set_reader(Arc::new(|| None));
        for i in 0..4 {
            assert_eq!(settle(&mut guard, t0 + READ_INTERVAL * i), None);
        }
        assert_eq!(guard.status().pct, None);
    }

    struct Sysfs(std::path::PathBuf);

    impl Sysfs {
        fn new(tag: &str) -> Self {
            Self(std::env::temp_dir().join(format!("trellis-psy-{tag}-{}", std::process::id())))
        }

        fn supply(&self, name: &str, attributes: &[(&str, &str)]) -> std::io::Result<()> {
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir)?;
            for (key, value) in attributes {
                std::fs::write(dir.join(key), format!("{value}\n"))?;
            }
            Ok(())
        }
    }

    impl Drop for Sysfs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sysfs_skips_peripherals_and_empty_bays_and_reads_the_laptop_battery() -> TestResult {
        let sys = Sysfs::new("one");
        assert_eq!(read_power_supplies(&sys.0), None, "no such directory");
        sys.supply("ADP1", &[("type", "Mains"), ("online", "0")])?;
        sys.supply(
            "hid-stylus",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("capacity", "0"),
                ("status", "Discharging"),
            ],
        )?;
        sys.supply("BAT1", &[("type", "Battery"), ("present", "0")])?;
        assert_eq!(read_power_supplies(&sys.0), None, "no system battery");
        sys.supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("capacity", "42"),
                ("status", "Discharging"),
            ],
        )?;
        assert_eq!(read_power_supplies(&sys.0), on_battery(42));
        for status in ["Charging", "Full", "Not charging", "Unknown"] {
            sys.supply("BAT0", &[("status", status)])?;
            assert_eq!(read_power_supplies(&sys.0), plugged_in(42), "{status}");
        }
        for (key, bad) in [("capacity", "101"), ("capacity", "low"), ("capacity", "")] {
            sys.supply("BAT0", &[(key, bad)])?;
            assert_eq!(read_power_supplies(&sys.0), None, "{key}={bad:?}");
        }
        Ok(())
    }

    #[test]
    fn several_batteries_are_weighted_by_size() -> TestResult {
        let sys = Sysfs::new("two");
        let battery = |capacity, full, status| {
            [
                ("type", "Battery"),
                ("capacity", capacity),
                ("energy_full", full),
                ("status", status),
            ]
        };
        // An empty small battery next to a nearly full big one is not "empty".
        sys.supply("BAT0", &battery("0", "10", "Not charging"))?;
        sys.supply("BAT1", &battery("80", "30", "Discharging"))?;
        assert_eq!(read_power_supplies(&sys.0), on_battery(60));
        std::fs::remove_file(sys.0.join("BAT0/energy_full"))?;
        assert_eq!(read_power_supplies(&sys.0), on_battery(40), "equal weights");
        sys.supply("BAT0", &[("status", "Charging")])?;
        assert_eq!(read_power_supplies(&sys.0), plugged_in(40));
        Ok(())
    }
}
