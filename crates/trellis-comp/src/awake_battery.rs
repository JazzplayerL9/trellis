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
//! The warning every laptop user gets, stay-awake or not, is [`crate::low_battery`].
//!
//! # Where the numbers come from
//! `trellis-supervisor` publishes `UPower` data as `trellis_proto::PowerState`, but its link to
//! the compositor is publish-only (replies are drained unread) and it restarts with
//! `trellis-reload --shell`. A safety valve should not depend on another process or on D-Bus, so
//! this reads the kernel's files itself ([`crate::battery`]).
//!
//! # Research (Rule #5)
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

use std::time::{Duration, Instant};

use trellis_proto::config::PrivacyConfig;
use trellis_proto::stay_awake::AwakeBattery;

use crate::battery::{BatteryPoll, BatteryRead, BatteryReading};

/// How often the battery is read while the `sleep` level is on.
pub const READ_INTERVAL: Duration = Duration::from_secs(20);
/// How soon a reading at or below the release threshold is checked again.
pub const CONFIRM_INTERVAL: Duration = Duration::from_secs(3);
/// Consecutive low readings needed before the inhibitor is released.
pub const RELEASE_CONFIRMATIONS: u8 = 2;
/// How far above the warning threshold the charge must climb before it can warn again.
pub const WARN_REARM_MARGIN_PCT: u8 = 3;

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
#[derive(Debug, Default)]
pub struct BatteryGuard {
    poll: BatteryPoll,
    latest: Option<BatteryReading>,
    valve: BatteryValve,
    rule: BatteryRule,
    released_at: Option<u8>,
}

impl BatteryGuard {
    /// Uses `read` from now on. Without a reader the valve never acts.
    pub fn set_reader(&mut self, read: BatteryRead) {
        self.poll.set_reader(read);
        self.reset();
    }

    /// Applies the configured thresholds.
    pub const fn set_rule(&mut self, rule: BatteryRule) {
        self.rule = rule;
    }

    /// Forgets readings, warnings and the last release: stay-awake was just set by hand.
    pub fn reset(&mut self) {
        self.poll.stop();
        self.latest = None;
        self.valve = BatteryValve::default();
        self.released_at = None;
    }

    /// Starts due reads and judges finished ones. `sleep_blocked` says whether the `sleep`
    /// level is on; while it is not, nothing is read.
    pub fn tick(&mut self, sleep_blocked: bool, now: Instant) -> Option<BatteryEvent> {
        if !sleep_blocked || self.rule.is_disabled() {
            self.poll.stop();
            self.latest = None;
            return None;
        }
        let mut event = None;
        if let Some(answer) = self.poll.take_answer(now) {
            self.latest = answer;
            event = self.valve.observe(self.rule, answer);
            self.poll.read_again(if self.valve.is_confirming() {
                now + CONFIRM_INTERVAL
            } else {
                now + READ_INTERVAL
            });
        }
        if let Some(BatteryEvent::Released { pct }) = event {
            self.reset();
            self.released_at = Some(pct);
        } else {
            self.poll.start_if_due(now);
        }
        event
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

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
        while guard.poll.is_reading() && Instant::now() < deadline {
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
}
