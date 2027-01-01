//! Decides when to warn about a low battery, and when the machine must be put to rest before it
//! is empty. [`LowBattery`] only judges readings; `wayland_headless::low_battery` reads, tells
//! the user and acts.
//!
//! # Rules
//! - **One warning per descent.** It comes back only after the charge has climbed more than
//!   [`REARM_MARGIN_PCT`] above the threshold, so a charge that hovers there warns once.
//! - **At or below, never "equal to".** The charge can jump over a threshold (after a sleep, or
//!   after the plug is pulled), so the lowest step that was passed counts.
//! - **A minute before acting**, which a plug ends, and so does the user's Cancel. The action
//!   needs a low reading when the minute is over, not only one from its start.
//! - **Cancel holds** until the machine is plugged in or charged above the threshold.
//! - **Acting does not end it.** Whether the machine was refused its sleep or was woken again
//!   without a charger, another minute starts [`AGAIN_AFTER`] later.
//! - **Fail safe:** a battery that is missing or cannot be read never starts anything.
//!
//! # Research (Rule #0 and #5)
//! - **KDE `PowerDevil`** (`daemon/powerdevilcore.cpp`, GPL-2.0-or-later, behaviour only): the
//!   model followed. A warning that stays, its percentage kept up to date, and closed by the
//!   plug; at the critical charge a notification with "Hibernate Now" and "Cancel" and 60 s to
//!   answer; a word that the computer stays on if the plug came in time.
//! - **GNOME `gsd-power`** (`plugins/power/gsd-power-manager.c`, GPL-2.0-or-later, behaviour
//!   only): three steps (low, critical, action) and a sound that repeats. Not followed: 20 s are
//!   short, and a sound in a loop is not calm.
//! - **`UPower`** (`UPower.conf`, GPL-2.0-or-later, behaviour only): puts the machine to sleep at
//!   2 % by itself. It stays as the last resort under this one.
//!
//! No code was copied.

use std::time::{Duration, Instant};

use trellis_proto::config::PowerConfig;

use crate::battery::BatteryReading;

/// How long the user has to plug in, or to say no.
pub const COUNTDOWN: Duration = Duration::from_secs(60);
/// How long after the action another countdown starts, if the battery is still as low.
pub const AGAIN_AFTER: Duration = Duration::from_secs(60);
/// How far above a threshold the charge must climb before it counts as passed again.
pub const REARM_MARGIN_PCT: u8 = 3;
/// How often the battery is read while nothing is wrong.
const CALM_INTERVAL: Duration = Duration::from_secs(20);
/// How often while a warning is up, so that the plug takes it away.
const WARNED_INTERVAL: Duration = Duration::from_secs(5);
/// How often while the countdown runs or is about to.
const URGENT_INTERVAL: Duration = Duration::from_secs(2);

/// The configured charges; `0` disables one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LowBatteryRule {
    /// Warn at or below this charge.
    pub low_pct: u8,
    /// Act at or below this charge.
    pub critical_pct: u8,
}

impl LowBatteryRule {
    /// The rule from the `[power]` settings.
    #[must_use]
    pub const fn from_config(power: &PowerConfig) -> Self {
        Self {
            low_pct: power.battery_low_pct,
            critical_pct: power.battery_critical_pct,
        }
    }

    /// Whether neither charge is set.
    #[must_use]
    pub const fn is_disabled(self) -> bool {
        self.low_pct == 0 && self.critical_pct == 0
    }
}

/// What a reading calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LowBatteryEvent {
    /// Warn.
    Low {
        /// Charge at the time.
        pct: u8,
    },
    /// The countdown has started.
    Critical {
        /// Charge at the time.
        pct: u8,
    },
    /// The minute is over: act.
    Act,
    /// The charge has changed while a warning or the countdown is on.
    Changed {
        /// Charge at the time.
        pct: u8,
    },
    /// The danger is over, by the plug or by a higher charge.
    Over {
        /// Whether the machine was about to be put to rest.
        was_counting: bool,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Critical {
    #[default]
    Quiet,
    /// One low reading; the next one must agree.
    Confirming,
    Counting {
        until: Instant,
    },
    Cancelled,
    Acted {
        again: Instant,
    },
}

/// The judge of the readings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LowBattery {
    /// The user was warned in this descent.
    warned: bool,
    /// The charge the user was last told, while something is on.
    told: Option<u8>,
    critical: Critical,
}

impl LowBattery {
    /// Judges one reading.
    pub fn observe(
        &mut self,
        rule: LowBatteryRule,
        reading: Option<BatteryReading>,
        now: Instant,
    ) -> Option<LowBatteryEvent> {
        // Not knowing is no reason to start anything, nor to call off what is under way.
        let BatteryReading { pct, discharging } = reading?;
        if pct > rule.low_pct.saturating_add(REARM_MARGIN_PCT) {
            self.warned = false;
        }
        let over = |threshold: u8| pct > threshold.saturating_add(REARM_MARGIN_PCT);
        if !discharging || over(rule.low_pct.max(rule.critical_pct)) {
            return self.end();
        }
        if over(rule.critical_pct) {
            self.critical = Critical::Quiet;
        }
        if rule.critical_pct > 0
            && pct <= rule.critical_pct
            && let Some(event) = self.critical_step(pct, now)
        {
            return Some(event);
        }
        if rule.low_pct > 0 && pct <= rule.low_pct && !self.warned {
            self.warned = true;
            self.told = Some(pct);
            return Some(LowBatteryEvent::Low { pct });
        }
        if self.told.is_some_and(|told| told != pct) {
            self.told = Some(pct);
            return Some(LowBatteryEvent::Changed { pct });
        }
        None
    }

    fn critical_step(&mut self, pct: u8, now: Instant) -> Option<LowBatteryEvent> {
        match self.critical {
            Critical::Quiet => self.critical = Critical::Confirming,
            Critical::Counting { until } if now >= until => {
                let again = now + AGAIN_AFTER;
                self.critical = Critical::Acted { again };
                return Some(LowBatteryEvent::Act);
            }
            Critical::Acted { again } if now < again => {}
            Critical::Confirming | Critical::Acted { .. } => {
                let until = now + COUNTDOWN;
                self.critical = Critical::Counting { until };
                self.warned = true;
                self.told = Some(pct);
                return Some(LowBatteryEvent::Critical { pct });
            }
            Critical::Counting { .. } | Critical::Cancelled => {}
        }
        None
    }

    /// Everything is fine again.
    fn end(&mut self) -> Option<LowBatteryEvent> {
        let was_counting = self.is_counting();
        self.critical = Critical::Quiet;
        self.told
            .take()
            .map(|_| LowBatteryEvent::Over { was_counting })
    }

    /// The user said no to the countdown.
    pub const fn cancel(&mut self) {
        if self.is_counting() {
            self.critical = Critical::Cancelled;
            self.told = None;
        }
    }

    /// Nothing will be done when the minute is over; the message stays until the plug comes.
    pub const fn only_warn(&mut self) {
        if self.is_counting() {
            self.critical = Critical::Cancelled;
        }
    }

    /// The user wants it now. Returns whether a countdown was on.
    pub fn hurry(&mut self, now: Instant) -> bool {
        let counting = self.is_counting();
        if counting {
            let again = now + AGAIN_AFTER;
            self.critical = Critical::Acted { again };
        }
        counting
    }

    /// Whether the countdown runs.
    #[must_use]
    pub const fn is_counting(&self) -> bool {
        matches!(self.critical, Critical::Counting { .. })
    }

    /// When the battery should be read again.
    #[must_use]
    pub const fn next_read(&self) -> Duration {
        match self.critical {
            Critical::Confirming | Critical::Counting { .. } => URGENT_INTERVAL,
            _ if self.told.is_some() => WARNED_INTERVAL,
            _ => CALM_INTERVAL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LowBatteryEvent::{Act, Changed, Critical, Low, Over};
    use super::*;

    const RULE: LowBatteryRule = LowBatteryRule {
        low_pct: 15,
        critical_pct: 5,
    };

    /// A battery judged once a second.
    struct Trip {
        judge: LowBattery,
        now: Instant,
    }

    impl Trip {
        fn new() -> Self {
            Self {
                judge: LowBattery::default(),
                now: Instant::now(),
            }
        }

        fn reads(&mut self, pct: u8, discharging: bool) -> Option<LowBatteryEvent> {
            self.now += Duration::from_secs(1);
            let reading = BatteryReading { pct, discharging };
            self.judge.observe(RULE, Some(reading), self.now)
        }

        fn on_battery(&mut self, pct: u8) -> Option<LowBatteryEvent> {
            self.reads(pct, true)
        }

        fn count_down(&mut self, pct: u8) {
            let _ = self.on_battery(pct);
            assert_eq!(self.on_battery(pct), Some(Critical { pct }));
            assert!(self.judge.is_counting());
        }
    }

    #[test]
    fn a_descent_warns_once_then_counts_down_and_acts() {
        let mut trip = Trip::new();
        assert_eq!(trip.on_battery(16), None);
        assert_eq!(trip.on_battery(15), Some(Low { pct: 15 }));
        assert_eq!(trip.on_battery(15), None);
        assert_eq!(trip.on_battery(14), Some(Changed { pct: 14 }));
        assert_eq!(trip.on_battery(5), Some(Changed { pct: 5 }));
        assert_eq!(trip.on_battery(5), Some(Critical { pct: 5 }));
        for _ in 0..59 {
            assert_eq!(trip.on_battery(5), None);
        }
        assert_eq!(trip.on_battery(5), Some(Act));
        assert_eq!(trip.on_battery(5), None, "once");
    }

    #[test]
    fn a_charge_that_hovers_warns_once() {
        let mut trip = Trip::new();
        assert_eq!(trip.on_battery(15), Some(Low { pct: 15 }));
        for pct in [16, 15, 17, 14, 18, 15] {
            assert!(!matches!(trip.on_battery(pct), Some(Low { .. })), "{pct}");
        }
        // Plugged in for a moment: the message goes, and does not come back.
        let gone = Some(Over {
            was_counting: false,
        });
        assert_eq!(trip.reads(15, false), gone);
        assert_eq!(trip.on_battery(15), None);
        assert_eq!(trip.reads(19, false), None);
        assert_eq!(trip.on_battery(15), Some(Low { pct: 15 }));
    }

    #[test]
    fn a_jump_over_both_steps_ends_in_the_countdown() {
        let mut trip = Trip::new();
        assert_eq!(trip.on_battery(40), None);
        assert_eq!(trip.on_battery(3), Some(Low { pct: 3 }));
        assert_eq!(trip.on_battery(3), Some(Critical { pct: 3 }));
    }

    #[test]
    fn the_plug_calls_it_off_until_the_last_moment() {
        let mut trip = Trip::new();
        trip.count_down(5);
        trip.now += COUNTDOWN;
        assert_eq!(trip.reads(5, false), Some(Over { was_counting: true }));
        trip.now += COUNTDOWN;
        // Pulled out again: a whole new minute.
        trip.count_down(5);
    }

    #[test]
    fn cancel_holds_until_the_machine_was_plugged_in() {
        let mut trip = Trip::new();
        trip.count_down(5);
        trip.judge.cancel();
        trip.now += COUNTDOWN * 3;
        for pct in [5, 4, 3, 2] {
            assert_eq!(trip.on_battery(pct), None, "{pct}");
        }
        assert_eq!(trip.reads(2, false), None);
        trip.count_down(2);
    }

    #[test]
    fn a_warning_without_an_action_comes_once_and_goes_with_the_plug() {
        let mut trip = Trip::new();
        trip.count_down(5);
        trip.judge.only_warn();
        trip.now += COUNTDOWN * 3;
        assert_eq!(trip.on_battery(5), None);
        assert_eq!(trip.on_battery(4), Some(Changed { pct: 4 }));
        let gone = Some(Over {
            was_counting: false,
        });
        assert_eq!(trip.reads(4, false), gone);
    }

    #[test]
    fn another_minute_starts_when_acting_did_not_help() {
        let mut trip = Trip::new();
        trip.count_down(5);
        trip.now += COUNTDOWN;
        assert_eq!(trip.on_battery(4), Some(Act));
        assert_ne!(trip.on_battery(4), Some(Critical { pct: 4 }));
        trip.now += AGAIN_AFTER;
        assert_eq!(trip.on_battery(4), Some(Critical { pct: 4 }));
        assert!(trip.judge.hurry(trip.now));
        assert!(!trip.judge.hurry(trip.now));
    }

    #[test]
    fn what_cannot_be_read_neither_starts_nor_acts() {
        let mut trip = Trip::new();
        assert_eq!(trip.judge.observe(RULE, None, trip.now), None);
        trip.count_down(5);
        trip.now += COUNTDOWN;
        assert_eq!(trip.judge.observe(RULE, None, trip.now), None);
        assert!(trip.judge.is_counting());
    }

    #[test]
    fn zero_turns_a_step_off() {
        let now = Instant::now();
        let low = Some(BatteryReading {
            pct: 1,
            discharging: true,
        });
        let only = |low_pct, critical_pct| {
            let rule = LowBatteryRule {
                low_pct,
                critical_pct,
            };
            let mut judge = LowBattery::default();
            [0, 1, 2].map(|_| judge.observe(rule, low, now))
        };
        assert_eq!(only(15, 0), [Some(Low { pct: 1 }), None, None]);
        assert_eq!(only(0, 5), [None, Some(Critical { pct: 1 }), None]);
        assert_eq!(only(0, 0), [None; 3]);
    }
}
