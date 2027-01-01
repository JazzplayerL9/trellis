//! Reads the machine's battery from `/sys/class/power_supply`, never on the frame loop.
//!
//! Reading a battery can block on the embedded controller, so each read runs on a short-lived
//! thread. A read without an answer after [`READ_TIMEOUT`] counts as unreadable and is tried
//! again, with at most [`MAX_READ_THREADS`] threads stuck at once. [`BatteryPoll`] does that for
//! whoever wants the charge ([`crate::awake_battery`], [`crate::low_battery`]).
//!
//! # Research (Rule #5)
//! - **Linux** `Documentation/ABI/testing/sysfs-class-power` (GPL-2.0, public ABI): `type`,
//!   `scope` (`Device` marks a stylus or mouse battery, which must not count), `present`,
//!   `status`, `capacity`, and `energy_full`/`charge_full`.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tracing::warn;

/// The kernel's power-supply class directory.
pub const POWER_SUPPLY_DIR: &str = "/sys/class/power_supply";
/// How long a read may take before it counts as unreadable.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Read threads alive at once, counting abandoned ones the kernel has not let go of.
pub const MAX_READ_THREADS: usize = 3;
/// How long after a read was started the next one is due, unless [`BatteryPoll::read_again`]
/// says otherwise.
const DEFAULT_INTERVAL: Duration = Duration::from_secs(20);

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

/// One battery reader: starts reads when they are due and hands over their answers.
#[derive(Default)]
pub struct BatteryPoll {
    read: Option<BatteryRead>,
    /// The read being waited for, and when it started.
    in_flight: Option<(Receiver<Option<BatteryReading>>, Instant)>,
    /// Every read thread holds a clone, so the count says how many are alive.
    threads: Arc<()>,
    next_read: Option<Instant>,
}

impl std::fmt::Debug for BatteryPoll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatteryPoll")
            .field("reading", &self.in_flight.is_some())
            .field("next_read", &self.next_read)
            .finish_non_exhaustive()
    }
}

impl BatteryPoll {
    /// Uses `read` from now on. Without a reader there is never an answer.
    pub fn set_reader(&mut self, read: BatteryRead) {
        self.read = Some(read);
        self.stop();
    }

    /// Forgets the read under way; the next one is due at once.
    pub fn stop(&mut self) {
        self.in_flight = None;
        self.next_read = None;
    }

    /// What a finished read found, once. The inner `None` is a battery that is missing or
    /// cannot be read.
    pub fn take_answer(&mut self, now: Instant) -> Option<Option<BatteryReading>> {
        let (answer, started) = self.in_flight.as_ref()?;
        let late = now.saturating_duration_since(*started) >= READ_TIMEOUT;
        let result = answer.try_recv();
        if result == Err(TryRecvError::Empty) && !late {
            return None;
        }
        if late && result.is_err() {
            warn!("reading the battery takes too long; trying again");
        }
        self.in_flight = None;
        Some(result.unwrap_or(None))
    }

    /// When the next read is due.
    pub const fn read_again(&mut self, at: Instant) {
        self.next_read = Some(at);
    }

    /// Whether a read is under way.
    #[must_use]
    pub const fn is_reading(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Starts a read if one is due and none is under way.
    pub fn start_if_due(&mut self, now: Instant) {
        if self.in_flight.is_some() || self.next_read.is_some_and(|at| now < at) {
            return;
        }
        self.next_read = Some(now + DEFAULT_INTERVAL);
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_stuck_read_is_given_up_and_retried_with_few_threads() -> TestResult {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let started = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&started);
        let mut poll = BatteryPoll::default();
        poll.set_reader(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            // Blocks until the test drops `release`.
            let _ = gate.lock().map(|gate| gate.recv());
            None
        }));
        let t = Instant::now();
        poll.start_if_due(t);
        let first = poll.in_flight.as_ref().ok_or("no read started")?.1;
        let almost = t + READ_TIMEOUT.saturating_sub(Duration::from_secs(1));
        assert_eq!(poll.take_answer(almost), None);
        poll.start_if_due(almost);
        assert_eq!(poll.in_flight.as_ref().map(|(_, at)| *at), Some(first));
        assert_eq!(poll.take_answer(t + READ_TIMEOUT), Some(None), "given up");
        for minute in 1..20 {
            let now = t + Duration::from_secs(60 * minute);
            let _ = poll.take_answer(now);
            poll.start_if_due(now);
        }
        assert_eq!(Arc::strong_count(&poll.threads), MAX_READ_THREADS + 1);
        assert!(started.load(Ordering::SeqCst) <= MAX_READ_THREADS);
        drop(release);
        Ok(())
    }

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
