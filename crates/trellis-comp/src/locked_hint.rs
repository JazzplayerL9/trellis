//! Tells `systemd-logind` whether the session is locked (`LockedHint`, shown by
//! `loginctl show-session` and read by programs that hold back while nobody can see the screen).
//!
//! The hint follows the compositor's own lock state: set once an `ext-session-lock-v1` locker has
//! been confirmed and the desktop is hidden, cleared once that locker has unlocked. A locker that
//! crashes leaves the session locked, and the hint with it. A program that only asks for a lock
//! changes nothing.
//!
//! It is a hint: Trellis never reads it back, and nothing here can lock or unlock.
//!
//! # Rules
//! - The bus is asked on a worker thread, one call at a time, so calls cannot overtake each other
//!   and the last state always wins, however quickly it changes.
//! - A new compositor reports its state even if it is "unlocked": the one before a reload may have
//!   left something else.
//! - A failed call is repeated after [`RETRY`] and logged once.
//!
//! Only `--drm` turns this on ([`crate::HeadlessWaylandServer::enable_locked_hint`]); `--nested`
//! and tests must not speak for the session they run in.
//!
//! # Research (Rule #5)
//! - **`org.freedesktop.login1(5)`**: `SetLockedHint(b)` on the session object "is intended to be
//!   used by the desktop environment to tell systemd-logind when the session is locked and
//!   unlocked". The object `/org/freedesktop/login1/session/auto` stands for the caller's session.
//! - **GNOME Shell** (`js/ui/screenShield.js`, GPL-2.0-or-later, behaviour only) and **KDE's
//!   `kscreenlocker`** (GPL-2.0-or-later, behaviour only) set it from the locker's state too.
//!
//! No code was copied.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};

use crate::logind::LogindBus;

/// The wait before a failed call is made again.
pub const RETRY: Duration = Duration::from_secs(30);

/// One blocking call with the state to report; runs on a worker thread.
pub type HintCall = Arc<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

/// A call under way.
#[derive(Debug)]
struct Pending {
    locked: bool,
    answer: Receiver<Result<(), String>>,
}

/// Keeps logind's `LockedHint` in step with the lock screen.
pub struct LockedHint {
    call: HintCall,
    /// What logind last accepted; `None` before that.
    told: Option<bool>,
    pending: Option<Pending>,
    retry_at: Option<Instant>,
    failure_logged: bool,
}

impl std::fmt::Debug for LockedHint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockedHint")
            .field("told", &self.told)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl LockedHint {
    /// Reports to the logind on `bus`.
    #[must_use]
    pub fn new(bus: LogindBus) -> Self {
        Self::with_call(Arc::new(move |locked| bus.set_locked_hint(locked)))
    }

    /// As [`Self::new`], with `call` in place of logind.
    #[must_use]
    pub fn with_call(call: HintCall) -> Self {
        Self {
            call,
            told: None,
            pending: None,
            retry_at: None,
            failure_logged: false,
        }
    }

    /// Collects an answer and reports `locked` if logind does not know it yet. Never blocks; call
    /// it every pump.
    pub fn sync(&mut self, locked: bool, now: Instant) {
        self.collect(now);
        let due = self.retry_at.is_none_or(|at| now >= at);
        if self.told != Some(locked) && self.pending.is_none() && due {
            self.send(locked, now);
        }
    }

    fn collect(&mut self, now: Instant) {
        let Some(pending) = &self.pending else {
            return;
        };
        let answer = match pending.answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the request thread died".to_owned()),
            Ok(answer) => answer,
        };
        let locked = pending.locked;
        self.pending = None;
        match answer {
            Ok(()) => {
                debug!(locked, "told logind whether the session is locked");
                if self.failure_logged {
                    info!("logind takes the locked hint again");
                }
                self.told = Some(locked);
                self.retry_at = None;
                self.failure_logged = false;
            }
            Err(err) => self.failed(&err, now),
        }
    }

    fn send(&mut self, locked: bool, now: Instant) {
        let (tx, answer) = mpsc::channel();
        let call = Arc::clone(&self.call);
        let spawned = std::thread::Builder::new()
            .name("trellis-locked-hint".to_owned())
            .spawn(move || {
                let _ = tx.send(call(locked));
            });
        match spawned {
            Ok(_) => self.pending = Some(Pending { locked, answer }),
            Err(err) => self.failed(&err.to_string(), now),
        }
    }

    fn failed(&mut self, err: &str, now: Instant) {
        if !self.failure_logged {
            warn!(error = %err, "logind does not know whether the session is locked; trying again");
        }
        self.failure_logged = true;
        // It may have taken the call and only the answer got lost.
        self.told = None;
        self.retry_at = Some(now + RETRY);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A logind that answers when told to.
    struct Slow {
        hint: LockedHint,
        calls: Arc<Mutex<Vec<bool>>>,
        answers: mpsc::Sender<Result<(), String>>,
    }

    impl Slow {
        fn new() -> Self {
            let calls: Arc<Mutex<Vec<bool>>> = Arc::default();
            let (answers, next) = mpsc::channel();
            let (book, next) = (Arc::clone(&calls), Mutex::new(next));
            let hint = LockedHint::with_call(Arc::new(move |locked| {
                book.lock().map_err(|e| e.to_string())?.push(locked);
                let next = next.lock().map_err(|e| e.to_string())?;
                next.recv_timeout(Duration::from_secs(10))
                    .map_err(|e| e.to_string())?
            }));
            Self {
                hint,
                calls,
                answers,
            }
        }

        /// Syncs until `calls` have been made and none is under way, or `pending` is.
        fn until(&mut self, locked: bool, now: Instant, calls: &[bool], pending: bool) -> bool {
            let end = Instant::now() + Duration::from_secs(10);
            while Instant::now() < end {
                self.hint.sync(locked, now);
                let made = self.calls.lock().is_ok_and(|made| *made == calls);
                if made && self.hint.pending.is_some() == pending {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        }
    }

    #[test]
    fn calls_go_out_one_at_a_time_and_the_last_state_wins() -> TestResult {
        let now = Instant::now();
        let mut slow = Slow::new();
        assert!(slow.until(false, now, &[false], true), "the first state");
        // Locked, unlocked and locked again while the first call is under way.
        for locked in [true, false, true] {
            slow.hint.sync(locked, now);
        }
        assert!(
            slow.until(true, now, &[false], true),
            "nothing overtakes it"
        );
        slow.answers.send(Ok(()))?;
        assert!(slow.until(true, now, &[false, true], true));
        slow.answers.send(Ok(()))?;
        assert!(slow.until(true, now, &[false, true], false));
        assert_eq!(slow.hint.told, Some(true));
        Ok(())
    }

    #[test]
    fn a_failed_call_is_repeated_later_with_the_state_of_then() -> TestResult {
        let now = Instant::now();
        let mut slow = Slow::new();
        assert!(slow.until(true, now, &[true], true));
        slow.answers.send(Err("no logind".to_owned()))?;
        assert!(slow.until(true, now, &[true], false));
        let early = now + (RETRY / 2);
        slow.hint.sync(false, early);
        assert!(slow.hint.pending.is_none(), "not yet");
        assert!(slow.until(false, now + RETRY, &[true, false], true));
        slow.answers.send(Ok(()))?;
        assert!(slow.until(false, now + RETRY, &[true, false], false));
        assert_eq!(slow.hint.told, Some(false));
        Ok(())
    }
}
