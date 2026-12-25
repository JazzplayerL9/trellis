//! Time limits that also count while the computer sleeps.
//!
//! What waits for the user's yes (a proposed command, a memory offer) must not still be good
//! after a night in the bag. [`Instant`] stands still during suspend on Linux
//! (`CLOCK_MONOTONIC`), so a limit is checked against the wall clock too. Timers do not wake up
//! early for that: whoever waits looks again now and then, and always before it acts.

use std::time::{Duration, Instant, SystemTime};

/// A moment on both clocks. The steady clock does not count time asleep, and the wall
/// clock can be set; limits hold on whichever says more time has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    /// The steady clock.
    pub steady: Instant,
    /// The wall clock.
    pub wall: SystemTime,
}

impl Clock {
    /// Now.
    #[must_use]
    pub fn now() -> Self {
        Self {
            steady: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// How long ago `since` was: the larger of what the two clocks say, and a wall clock
    /// that went backwards counts by how far it went.
    #[must_use]
    pub fn passed(self, since: Self) -> Duration {
        let steady = self.steady.saturating_duration_since(since.steady);
        let wall = match self.wall.duration_since(since.wall) {
            Ok(forward) => forward,
            Err(back) => back.duration(),
        };
        steady.max(wall)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_that_says_more_time_passed_counts() {
        let start = Clock::now();
        let at = |steady: u64, wall: SystemTime| Clock {
            steady: start.steady + Duration::from_secs(steady),
            wall,
        };
        let seconds = Duration::from_secs;
        assert_eq!(at(3, start.wall).passed(start), seconds(3));
        assert_eq!(at(3, start.wall + seconds(60)).passed(start), seconds(60));
        assert_eq!(at(3, start.wall - seconds(60)).passed(start), seconds(60));
        assert_eq!(start.passed(at(3, start.wall)), Duration::ZERO);
    }
}
