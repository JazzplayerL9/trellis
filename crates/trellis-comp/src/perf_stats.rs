//! Cheap counters that say what the compositor spent its time and memory traffic on.
//!
//! They exist so that every performance change can be measured on the real machine instead of
//! argued about: bytes copied out of client `wl_shm` pools, bytes uploaded to the GPU, frames
//! drawn, loop wake-ups. [`HeadlessWaylandState`](crate::HeadlessWaylandState) owns one
//! [`PerfStats`]; the `--drm` backend logs [`PerfStats::take_report`] every ten seconds when
//! `TRELLIS_PERF_LOG` is set in its environment (target `trellis_perf`), and tests read the
//! counters directly.
//!
//! All arithmetic saturates: a counter that reaches `u64::MAX` stays there instead of wrapping
//! to a small, plausible-looking number.
//!
//! # Research (Rule #5)
//! Mature compositors expose the same kind of numbers through a tracing profiler rather than a
//! log line: niri and cosmic-comp wrap their render and commit paths in Tracy spans
//! (`tracy-client`, behind a cargo feature), Mutter emits sysprof marks (`COGL_TRACE`), and
//! `KWin` ships a "Show Paint" effect that flashes repainted regions. A profiler dependency is
//! more than this needs:
//! the question to answer here is "how many bytes per commit, how many wake-ups per second",
//! which plain counters answer and a headless test can assert on.

use std::time::Duration;

/// Environment variable that turns the ten-second `trellis_perf` log line on.
pub const PERF_LOG_ENV: &str = "TRELLIS_PERF_LOG";

/// Counters since the last [`PerfStats::take_report`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PerfStats {
    /// Times the event loop returned from waiting.
    pub wakes: u64,
    /// Full ticks run (client dispatch, timers, publishing state).
    pub ticks: u64,
    /// Frames composited and queued for a page flip.
    pub frames_drawn: u64,
    /// Physical pixels painted in those frames (a place painted in two frames counts twice).
    pub pixels_painted: u64,
    /// Redraws asked for that drew nothing.
    pub frames_skipped: u64,
    /// `wl_shm` buffer commits ingested.
    pub shm_commits: u64,
    /// Bytes copied out of client `wl_shm` pools.
    pub shm_bytes_copied: u64,
    /// Bytes of `wl_shm` pixels uploaded into GPU textures.
    pub shm_bytes_uploaded: u64,
    /// Uploads of the whole-screen base frame.
    pub base_uploads: u64,
    /// Time spent in full ticks, in nanoseconds.
    pub tick_ns_total: u64,
    /// The part of that in which clients were read and their new pictures taken over.
    pub pump_ns_total: u64,
    /// Time spent compositing frames, in nanoseconds.
    pub frame_ns_total: u64,
    /// The part of that spent on getting a buffer and handing it to the screen.
    pub submit_ns_total: u64,
    /// The slowest single frame, in nanoseconds.
    pub frame_ns_max: u64,
}

/// `duration` in whole nanoseconds, saturating.
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

impl PerfStats {
    /// Counts one `wl_shm` commit that copied `bytes` out of the client's pool.
    pub const fn note_shm_commit(&mut self, bytes: u64) {
        self.shm_commits = self.shm_commits.saturating_add(1);
        self.shm_bytes_copied = self.shm_bytes_copied.saturating_add(bytes);
    }

    /// Counts `bytes` of `wl_shm` pixels uploaded to the GPU.
    pub const fn note_shm_upload(&mut self, bytes: u64) {
        self.shm_bytes_uploaded = self.shm_bytes_uploaded.saturating_add(bytes);
    }

    /// Counts one upload of the base frame.
    pub const fn note_base_upload(&mut self) {
        self.base_uploads = self.base_uploads.saturating_add(1);
    }

    /// Counts one return of the event loop from waiting.
    pub const fn note_wake(&mut self) {
        self.wakes = self.wakes.saturating_add(1);
    }

    /// Counts one full tick that took `took`.
    pub fn note_tick(&mut self, took: Duration) {
        self.ticks = self.ticks.saturating_add(1);
        self.tick_ns_total = self.tick_ns_total.saturating_add(nanos(took));
    }

    /// Adds the time one round of reading the clients took.
    pub fn note_pump(&mut self, took: Duration) {
        self.pump_ns_total = self.pump_ns_total.saturating_add(nanos(took));
    }

    /// Counts one composited frame that took `took`, `submit` of it outside of painting, and
    /// painted `pixels`.
    pub fn note_frame(&mut self, took: Duration, submit: Duration, pixels: u64) {
        self.submit_ns_total = self.submit_ns_total.saturating_add(nanos(submit));
        self.pixels_painted = self.pixels_painted.saturating_add(pixels);
        let ns = nanos(took);
        self.frames_drawn = self.frames_drawn.saturating_add(1);
        self.frame_ns_total = self.frame_ns_total.saturating_add(ns);
        self.frame_ns_max = self.frame_ns_max.max(ns);
    }

    /// Counts one redraw that turned out to draw nothing.
    pub const fn note_frame_skipped(&mut self) {
        self.frames_skipped = self.frames_skipped.saturating_add(1);
    }

    /// One line with every counter, then resets them all to zero.
    pub fn take_report(&mut self) -> String {
        let s = std::mem::take(self);
        format!(
            "wakes={} ticks={} frames_drawn={} pixels_painted={} frames_skipped={} shm_commits={} \
             shm_bytes_copied={} shm_bytes_uploaded={} base_uploads={} tick_ns_total={} \
             pump_ns_total={} frame_ns_total={} submit_ns_total={} frame_ns_max={}",
            s.wakes,
            s.ticks,
            s.frames_drawn,
            s.pixels_painted,
            s.frames_skipped,
            s.shm_commits,
            s.shm_bytes_copied,
            s.shm_bytes_uploaded,
            s.base_uploads,
            s.tick_ns_total,
            s.pump_ns_total,
            s.frame_ns_total,
            s.submit_ns_total,
            s.frame_ns_max,
        )
    }
}

/// Whether the perf log was asked for: `value` is the variable's content, if set. Empty and
/// `0` mean off, so `TRELLIS_PERF_LOG=0` does what it looks like.
#[must_use]
pub fn perf_log_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_add_up_and_the_report_resets_them() {
        let mut stats = PerfStats::default();
        stats.note_wake();
        stats.note_wake();
        stats.note_tick(Duration::from_nanos(5));
        stats.note_pump(Duration::from_nanos(4));
        stats.note_shm_commit(100);
        stats.note_shm_commit(20);
        stats.note_shm_upload(7);
        stats.note_base_upload();
        stats.note_frame(Duration::from_nanos(30), Duration::from_nanos(2), 100);
        stats.note_frame(Duration::from_nanos(10), Duration::from_nanos(1), 50);
        stats.note_frame_skipped();
        assert_eq!(
            stats,
            PerfStats {
                wakes: 2,
                ticks: 1,
                frames_drawn: 2,
                pixels_painted: 150,
                frames_skipped: 1,
                shm_commits: 2,
                shm_bytes_copied: 120,
                shm_bytes_uploaded: 7,
                base_uploads: 1,
                tick_ns_total: 5,
                pump_ns_total: 4,
                frame_ns_total: 40,
                submit_ns_total: 3,
                frame_ns_max: 30,
            }
        );
        assert_eq!(
            stats.take_report(),
            "wakes=2 ticks=1 frames_drawn=2 pixels_painted=150 frames_skipped=1 shm_commits=2 \
             shm_bytes_copied=120 shm_bytes_uploaded=7 base_uploads=1 tick_ns_total=5 \
             pump_ns_total=4 frame_ns_total=40 submit_ns_total=3 frame_ns_max=30"
        );
        assert_eq!(stats, PerfStats::default());
    }

    #[test]
    fn counters_saturate_instead_of_wrapping() {
        let mut stats = PerfStats {
            wakes: u64::MAX,
            ticks: u64::MAX,
            frames_drawn: u64::MAX,
            pixels_painted: u64::MAX - 1,
            frames_skipped: u64::MAX,
            shm_commits: u64::MAX,
            shm_bytes_copied: u64::MAX - 1,
            shm_bytes_uploaded: u64::MAX - 1,
            base_uploads: u64::MAX,
            tick_ns_total: u64::MAX - 1,
            pump_ns_total: u64::MAX - 1,
            frame_ns_total: u64::MAX - 1,
            submit_ns_total: u64::MAX - 1,
            frame_ns_max: 3,
        };
        stats.note_wake();
        stats.note_tick(Duration::MAX);
        stats.note_shm_commit(5);
        stats.note_shm_upload(5);
        stats.note_base_upload();
        stats.note_pump(Duration::MAX);
        stats.note_frame(Duration::MAX, Duration::MAX, 5);
        stats.note_frame_skipped();
        assert_eq!(
            stats,
            PerfStats {
                wakes: u64::MAX,
                ticks: u64::MAX,
                frames_drawn: u64::MAX,
                pixels_painted: u64::MAX,
                frames_skipped: u64::MAX,
                shm_commits: u64::MAX,
                shm_bytes_copied: u64::MAX,
                shm_bytes_uploaded: u64::MAX,
                base_uploads: u64::MAX,
                tick_ns_total: u64::MAX,
                pump_ns_total: u64::MAX,
                frame_ns_total: u64::MAX,
                submit_ns_total: u64::MAX,
                frame_ns_max: u64::MAX,
            }
        );
    }

    #[test]
    fn the_log_switch_reads_empty_and_zero_as_off() {
        assert!(!perf_log_enabled(None));
        assert!(!perf_log_enabled(Some("")));
        assert!(!perf_log_enabled(Some("0")));
        assert!(perf_log_enabled(Some("1")));
        assert!(perf_log_enabled(Some("yes")));
    }
}
