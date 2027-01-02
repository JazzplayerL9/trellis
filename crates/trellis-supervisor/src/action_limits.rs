//! How fast the AI may act.
//!
//! A model that loops, or was talked into something by text on the screen, should not be able
//! to fill the desktop with windows before the user can react. Two token buckets bound it:
//! [`MAX_ACTIONS`] per [`ACTIONS_WINDOW`] for everything, and within that [`MAX_LAUNCHES`] per
//! [`LAUNCHES_WINDOW`] for starting applications. Every request is charged before it is looked
//! at, undo and requests that end up refused included, so there is no cheap way to keep trying.
//! A normal request ("browser on tag 3, terminal next to it") takes three to six.
//!
//! # Research
//! - **Token bucket / GCRA** (ITU-T I.371, "virtual scheduling"): instead of a refilled
//!   counter, keep the time at which the bucket will be full again. One [`Instant`] per bucket,
//!   whole-number arithmetic, and the caller passes the time in, so tests need no waiting.
//! - **Android's background activity limits and browsers' popup limits**: programs acting
//!   without a fresh user gesture get a small burst and then a refusal with a reason, rather
//!   than a queue that plays out later.

use std::time::{Duration, Instant};

use trellis_proto::{ActionError, ActionErrorCode, DesktopAction};

/// Most requests of any kind in a burst.
pub const MAX_ACTIONS: u32 = 20;

/// Time in which [`MAX_ACTIONS`] become available again.
pub const ACTIONS_WINDOW: Duration = Duration::from_secs(10);

/// Most application launches in a burst.
pub const MAX_LAUNCHES: u32 = 3;

/// Time in which [`MAX_LAUNCHES`] become available again.
pub const LAUNCHES_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Bucket {
    window: Duration,
    interval: Duration,
    /// When every token is back; `None` or past means it is full.
    full_at: Option<Instant>,
}

impl Bucket {
    fn new(tokens: u32, window: Duration) -> Self {
        Self {
            window,
            interval: window / tokens.max(1),
            full_at: None,
        }
    }

    /// Takes a token, or says how long until there is one.
    fn take(&mut self, now: Instant) -> Result<(), Duration> {
        let owed = self
            .full_at
            .map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        let after = owed.saturating_add(self.interval);
        if after > self.window {
            return Err(after.saturating_sub(self.window));
        }
        self.full_at = now.checked_add(after);
        Ok(())
    }
}

/// Refused by [`ActionLimits::admit`].
#[derive(Debug)]
pub struct TooFast {
    /// What to answer.
    pub error: ActionError,
    /// Whether this is the first refused action since something was admitted; only that one is
    /// worth a line in the audit log.
    pub first: bool,
}

/// The buckets of one desk.
#[derive(Debug)]
pub struct ActionLimits {
    actions: Bucket,
    launches: Bucket,
    refusing: bool,
}

impl Default for ActionLimits {
    fn default() -> Self {
        Self {
            actions: Bucket::new(MAX_ACTIONS, ACTIONS_WINDOW),
            launches: Bucket::new(MAX_LAUNCHES, LAUNCHES_WINDOW),
            refusing: false,
        }
    }
}

impl ActionLimits {
    /// Charges one request (`None` is an undo) made at `now`.
    ///
    /// # Errors
    /// [`TooFast`] if its bucket is empty.
    pub fn admit(&mut self, action: Option<&DesktopAction>, now: Instant) -> Result<(), TooFast> {
        let result = self
            .actions
            .take(now)
            .map_err(|wait| ("actions", wait))
            .and_then(|()| match action {
                Some(
                    DesktopAction::LaunchApp { .. }
                    | DesktopAction::StartScene { .. }
                    | DesktopAction::SaveScene { .. }
                    | DesktopAction::OpenDocument { .. }
                    | DesktopAction::OpenWith { .. },
                ) => self
                    .launches
                    .take(now)
                    .map_err(|wait| ("application launches", wait)),
                _ => Ok(()),
            });
        // An undo has no action to log, so it must not use up the one line.
        let first = action.is_some() && !self.refusing;
        self.refusing = result.is_err() && (self.refusing || first);
        result.map_err(|(what, wait)| TooFast {
            error: ActionError::new(
                ActionErrorCode::RateLimited,
                format!(
                    "Too many {what} in a short time. Stop and tell the user what is done and \
                     what is left; more is possible in {} s.",
                    wait.as_secs().saturating_add(1)
                ),
            ),
            first,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOCUS: DesktopAction = DesktopAction::FocusWindow { window_id: 1 };

    fn admitted(
        limits: &mut ActionLimits,
        action: Option<&DesktopAction>,
        now: Instant,
        tries: u32,
    ) -> usize {
        (0..tries)
            .filter(|_| limits.admit(action, now).is_ok())
            .count()
    }

    #[test]
    fn a_burst_is_bounded_and_comes_back_with_time() {
        let mut limits = ActionLimits::default();
        let start = Instant::now();
        assert_eq!(admitted(&mut limits, Some(&FOCUS), start, 50), 20);
        // Undo has no tokens of its own.
        assert_eq!(admitted(&mut limits, None, start, 5), 0);
        let half_a_second = start + Duration::from_millis(500);
        assert_eq!(admitted(&mut limits, None, half_a_second, 5), 1);
        let later = start + Duration::from_mins(1);
        assert_eq!(admitted(&mut limits, Some(&FOCUS), later, 50), 20);
    }

    #[test]
    fn launches_have_a_smaller_share() {
        let launch = DesktopAction::LaunchApp {
            app_id: "foot".to_owned(),
        };
        let mut limits = ActionLimits::default();
        let start = Instant::now();
        assert_eq!(admitted(&mut limits, Some(&launch), start, 10), 3);
        // Refused launches were charged too: half of the twenty are gone.
        assert_eq!(admitted(&mut limits, Some(&FOCUS), start, 50), 10);
        let later = start + Duration::from_secs(11);
        assert_eq!(admitted(&mut limits, Some(&launch), later, 10), 1);
        // Opening documents starts applications too.
        let open = DesktopAction::OpenDocument {
            path: "~/Projects/a.txt".to_owned(),
        };
        assert_eq!(admitted(&mut limits, Some(&open), later, 10), 0);
        let with = DesktopAction::OpenWith {
            app_id: "foot".to_owned(),
            path: "~/Projects".to_owned(),
            options: Vec::new(),
        };
        let mut limits = ActionLimits::default();
        assert_eq!(admitted(&mut limits, Some(&with), later, 5), 3);
    }

    #[test]
    fn a_run_of_refusals_is_marked_once() {
        let mut limits = ActionLimits::default();
        let now = Instant::now();
        assert_eq!(admitted(&mut limits, Some(&FOCUS), now, 20), 20);
        let mut first = |action| limits.admit(action, now).err().map(|refused| refused.first);
        assert_eq!(first(None), Some(false));
        assert_eq!(first(Some(&FOCUS)), Some(true));
        assert_eq!(first(Some(&FOCUS)), Some(false));
    }
}
