//! The ten-second `trellis_perf` log line of `--drm` (see [`crate::perf_stats`]).
//!
//! Off unless `TRELLIS_PERF_LOG` was set (to anything but `0`) when the compositor started.
//! The counters themselves are always kept: they cost a few additions per tick.

use tracing::info;

use super::DrmRuntime;
use crate::perf_stats::{PERF_LOG_ENV, perf_log_enabled};

/// Seconds between two `trellis_perf` lines.
const REPORT_EVERY_SECS: u8 = 10;

/// Whether to log the counters, and how far the current ten seconds have got.
#[derive(Debug, Default)]
pub(super) struct PerfLog {
    enabled: bool,
    seconds: u8,
}

impl PerfLog {
    /// Reads `TRELLIS_PERF_LOG` once.
    pub(super) fn from_env() -> Self {
        Self {
            enabled: perf_log_enabled(std::env::var(PERF_LOG_ENV).ok().as_deref()),
            seconds: 0,
        }
    }

    /// One second passed; `true` every [`REPORT_EVERY_SECS`]th time if the log is on.
    const fn second_passed(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        self.seconds = self.seconds.saturating_add(1);
        if self.seconds < REPORT_EVERY_SECS {
            return false;
        }
        self.seconds = 0;
        true
    }
}

impl DrmRuntime {
    /// Once a second: logs and resets the counters when ten seconds are over.
    pub(super) fn report_perf(&mut self) {
        if self.perf_log.second_passed() {
            let report = self.server.state_mut().perf_stats_mut().take_report();
            info!(target: "trellis_perf", "{report}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_fires_every_tenth_second_and_only_when_enabled() {
        let mut off = PerfLog::default();
        assert!((0..100).all(|_| !off.second_passed()));

        let mut on = PerfLog {
            enabled: true,
            seconds: 0,
        };
        let fired: Vec<bool> = (0..20).map(|_| on.second_passed()).collect();
        let at: Vec<usize> = fired
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.then_some(i))
            .collect();
        assert_eq!(at, vec![9, 19]);
    }
}
