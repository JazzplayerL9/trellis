//! The ten-second `trellis_perf` log line of `--drm` (see [`crate::perf_stats`]).
//!
//! Off unless `TRELLIS_PERF_LOG` was set (to anything but `0`) when the compositor started, or
//! a file named [`SWITCH_FILE`] is in the runtime directory: that turns it on and off while the
//! session runs.
//! The counters themselves are always kept: they cost a few additions per tick.

use std::time::{Duration, Instant};

use tracing::info;
use trellis_proto::runtime_paths::pieces_file;
use trellis_watch::record::Record;

use super::DrmRuntime;
use crate::perf_stats::{PERF_LOG_ENV, perf_log_enabled};

/// While this file is in the runtime directory, the counters are logged.
const SWITCH_FILE: &str = "trellis-perf-log";
/// A piece that takes longer than this loses a picture on a screen with 60 of them a second.
pub(super) const FRAME_TIME: Duration = Duration::from_micros(16_667);
/// Seconds between two `trellis_perf` lines.
const REPORT_EVERY_SECS: u8 = 10;

/// Whether to log the counters, and how far the current ten seconds have got.
#[derive(Debug, Default)]
pub(super) struct PerfLog {
    enabled: bool,
    seconds: u8,
    /// What the compositor's pieces take, for `trellis-pieces`.
    pub(super) record: Record,
}

impl PerfLog {
    /// Reads `TRELLIS_PERF_LOG` once.
    pub(super) fn from_env() -> Self {
        Self {
            enabled: perf_log_enabled(std::env::var(PERF_LOG_ENV).ok().as_deref()),
            seconds: 0,
            record: Record::new(pieces_file("compositor")),
        }
    }

    /// One second passed; `true` every [`REPORT_EVERY_SECS`]th time if the log is on, which
    /// it also is while it is `switched_on`.
    const fn second_passed(&mut self, switched_on: bool) -> bool {
        if !self.enabled && !switched_on {
            self.seconds = 0;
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
    /// One round of the loop that began at `started` is over.
    pub(super) fn note_round(&mut self, started: Instant) {
        let now = Instant::now();
        let took = now.saturating_duration_since(started);
        self.perf_log
            .record
            .note("one round of everything", took, FRAME_TIME);
        self.perf_log.record.tend(now);
    }

    /// Once a second: logs and resets the counters when ten seconds are over.
    pub(super) fn report_perf(&mut self) {
        if self
            .perf_log
            .second_passed(self.runtime_dir.join(SWITCH_FILE).exists())
        {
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
        assert!((0..100).all(|_| !off.second_passed(false)));

        let mut on = PerfLog {
            enabled: true,
            ..PerfLog::default()
        };
        let fired: Vec<bool> = (0..20).map(|_| on.second_passed(false)).collect();
        let at: Vec<usize> = fired
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.then_some(i))
            .collect();
        assert_eq!(at, vec![9, 19]);

        // Switched on in a running session: ten seconds from then on.
        assert!((0..9).all(|_| !off.second_passed(true)));
        assert!(off.second_passed(true));
        assert!((0..5).all(|_| !off.second_passed(true)));
        assert!(!off.second_passed(false));
        assert!((0..9).all(|_| !off.second_passed(true)));
    }
}
