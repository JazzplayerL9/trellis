//! Notices a compositor that hangs: alive, but with a main loop that stands still.
//!
//! Such a screen is frozen, and nothing a person presses helps. The session's process
//! ([`crate::session_wrapper`]) ends it after [`HANG_TIME`], and then all goes as after a crash
//! ([`crate::crash_recovery`]): another one starts, locked if the screen was locked.
//!
//! # Rules
//! - The sign of life is the message about what guards the user, said again every
//!   [`SIGN_EVERY`] from the main loop itself. So there is no second channel, and an older
//!   session process understands it.
//! - Only a compositor that promises signs ([`crate::session_wrapper::ReadyMarker::signs`]) is
//!   watched: an older one would be ended for its silence.
//! - **Only time in which the watcher itself ran counts.** While the machine sleeps, is frozen
//!   before sleep or is out of memory, both stand still, and nobody hangs.
//! - Nothing is ended while it starts: a graphics driver may take its time.
//!
//! # Research
//! `KWin`'s wrapper (`kwin_wrapper.cpp`, GPL; read, no code taken) leaves the waiting to
//! systemd's watchdog, whose signal makes it restart the compositor. Trellis is started by the
//! login screen and not as a service, so its wrapper does the waiting too.

use std::time::{Duration, Instant};

/// How often a compositor says that it is alive.
pub const SIGN_EVERY: Duration = Duration::from_secs(5);

/// A compositor that was silent for this long hangs. Far more than any single step of it may
/// take, since being wrong costs windows.
pub const HANG_TIME: Duration = Duration::from_secs(30);

/// More than this between two looks means that the watcher was held up itself.
const LONGEST_GAP: Duration = Duration::from_secs(1);

/// Adds up the silence of one compositor.
#[derive(Debug)]
pub struct HangWatch {
    limit: Duration,
    silent: Duration,
    looked: Option<Instant>,
}

impl Default for HangWatch {
    fn default() -> Self {
        Self::after(HANG_TIME)
    }
}

impl HangWatch {
    /// Takes silence of `limit` for a hang.
    #[must_use]
    pub const fn after(limit: Duration) -> Self {
        Self {
            limit,
            silent: Duration::ZERO,
            looked: None,
        }
    }

    /// Call this again and again, with whether it was `heard` since the last call. Returns
    /// whether it hangs.
    pub fn look(&mut self, heard: bool, now: Instant) -> bool {
        let gap = self
            .looked
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        self.looked = Some(now);
        if heard {
            self.silent = Duration::ZERO;
        } else {
            self.silent = self.silent.saturating_add(gap.min(LONGEST_GAP));
        }
        self.silent >= self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks five times a second for `secs`, and returns whether it ever hung.
    fn silence(watch: &mut HangWatch, from: &mut Instant, secs: u32) -> bool {
        (0..secs * 5).any(|_| {
            *from += Duration::from_millis(200);
            watch.look(false, *from)
        })
    }

    #[test]
    fn long_silence_is_a_hang_and_a_sign_starts_it_anew() {
        let (mut watch, mut now) = (HangWatch::default(), Instant::now());
        assert!(!silence(&mut watch, &mut now, 29));
        assert!(!watch.look(true, now));
        assert!(!silence(&mut watch, &mut now, 29));
        assert!(silence(&mut watch, &mut now, 2));
    }

    #[test]
    fn time_in_which_the_watcher_stood_still_does_not_count() {
        let (mut watch, mut now) = (HangWatch::default(), Instant::now());
        for _ in 0..20 {
            // An hour each.
            now += Duration::from_secs(3600);
            assert!(!watch.look(false, now));
        }
        assert!(silence(&mut watch, &mut now, 11), "20 s and these");
    }
}
