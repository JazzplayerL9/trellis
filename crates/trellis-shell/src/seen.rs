//! Whether anybody can see a surface: the compositor says so by asking for its next frame.
//!
//! After a commit with a frame callback the compositor answers as soon as the picture was
//! shown. It does not while the screen is dark, or while a window hides the surface: that is
//! the meaning the Wayland protocol gives the callback ("clients should use it to throttle
//! drawing"). Running scripts and painting then is work for nobody.
//!
//! The answer comes with the frame that shows the surface again, so what it shows is brought up
//! to date at once. Should an answer ever get lost, the surface counts as seen again after
//! [`GIVE_UP`].

use std::time::{Duration, Instant};

/// How long the answer may take before nobody seems to look. Far more than a frame takes, even
/// on a busy machine.
pub const UNSEEN_AFTER: Duration = Duration::from_millis(500);

/// How long to believe that nobody looks.
pub const GIVE_UP: Duration = Duration::from_secs(90);

/// Follows the frame callbacks of one surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seen {
    /// Since when an answer is missing.
    asked: Option<Instant>,
}

impl Seen {
    /// A commit at `now` asked for a callback.
    pub fn asked(&mut self, now: Instant) {
        let fresh = self
            .asked
            .filter(|at| now.saturating_duration_since(*at) < GIVE_UP);
        self.asked = Some(fresh.unwrap_or(now));
    }

    /// The callback came.
    pub const fn answered(&mut self) {
        self.asked = None;
    }

    /// Whether the surface is seen at `now`, as far as can be told.
    #[must_use]
    pub fn at(&self, now: Instant) -> bool {
        self.asked.is_none_or(|at| {
            let waiting = now.saturating_duration_since(at);
            waiting < UNSEEN_AFTER || waiting >= GIVE_UP
        })
    }

    /// When [`Self::at`] becomes true although no answer came.
    #[must_use]
    pub fn gives_up_at(&self) -> Option<Instant> {
        self.asked.map(|at| at + GIVE_UP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_answer_means_unseen_until_it_comes_or_seems_lost() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut seen = Seen::default();
        assert!(seen.at(start), "never asked");
        seen.asked(start);
        assert!(seen.at(after(400)));
        assert!(!seen.at(after(500)));
        // Asking once more does not start the wait again.
        seen.asked(after(600));
        assert!(!seen.at(after(700)));
        seen.answered();
        assert!(seen.at(after(700)));

        seen.asked(start);
        assert_eq!(seen.gives_up_at(), Some(start + GIVE_UP));
        assert!(seen.at(start + GIVE_UP));
        // One more try: then it is unseen again.
        seen.asked(start + GIVE_UP);
        assert!(!seen.at(start + GIVE_UP + UNSEEN_AFTER));
    }
}
