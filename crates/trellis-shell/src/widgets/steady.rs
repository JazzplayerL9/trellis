//! A clock that does not jump forward, for deleting what cannot be had back.
//!
//! The wall clock can be set wrongly, by hand or by a bad time server, and a day would pass at
//! once. This one starts at the wall clock's time and then advances with the time since boot,
//! which counts sleep too. It never runs ahead of the wall clock, so whichever is earlier
//! decides. A process that starts after the jump cannot tell.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

/// See the module docs.
#[derive(Debug, Clone, Copy)]
pub struct SteadyClock {
    wall: DateTime<Utc>,
    uptime: Option<Duration>,
}

/// Time since boot, sleep included.
fn uptime() -> Option<Duration> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

impl SteadyClock {
    /// A clock that starts now.
    #[must_use]
    pub fn start() -> Self {
        Self {
            wall: Utc::now(),
            uptime: uptime(),
        }
    }

    /// The time now.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.at(Utc::now(), uptime())
    }

    fn at(&self, wall: DateTime<Utc>, uptime: Option<Duration>) -> DateTime<Utc> {
        let passed = uptime
            .zip(self.uptime)
            .and_then(|(now, start)| TimeDelta::from_std(now.saturating_sub(start)).ok());
        // Without /proc there is only the wall clock.
        passed.map_or(wall, |passed| wall.min(self.wall + passed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_of_the_wall_clock_passes_no_time() {
        let clock = SteadyClock {
            wall: Utc::now(),
            uptime: Some(Duration::from_secs(1000)),
        };
        let hour = TimeDelta::hours(1);
        let later = Some(Duration::from_secs(4600));
        let jumped = clock.wall + TimeDelta::days(40);
        assert_eq!(clock.at(jumped, later), clock.wall + hour);
        assert_eq!(clock.at(clock.wall + hour, later), clock.wall + hour);
        let back = clock.wall - TimeDelta::days(1);
        assert_eq!(clock.at(back, later), back, "set back: later, not earlier");
        assert_eq!(clock.at(jumped, None), jumped);
        assert!(uptime().is_some_and(|t| !t.is_zero()));
    }
}
