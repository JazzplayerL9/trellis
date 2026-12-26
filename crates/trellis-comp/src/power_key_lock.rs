//! Holds logind's `handle-power-key` lock while Trellis handles the power button
//! ([`crate::power_button`]), also across a reload.
//!
//! The lock is a file descriptor and lasts until every copy of it is closed. It lives in the
//! `--drm` process, so it ends with that process however it ends: the button is never dead
//! after a crash.
//!
//! A reload replaces the process, and between the two a press would power the machine off. As
//! for stay-awake ([`crate::awake_reload`]), a helper process holds a second copy meanwhile:
//! `trellis-awake hold-power-key`. It lets go ([`hold_is_over`]) when
//! - the next compositor holds its own lock, or was told not to want one;
//! - that compositor died, or the session it belongs to did;
//! - the status file is gone (logout);
//! - [`HOLD_TIMEOUT`] has passed, whatever happened.
//!
//! The next compositor writes its process id into the status file before it asks logind, so the
//! helper notices if it dies right then.
//!
//! logind counts a lock whose requesting process is gone like any other (checked in
//! `logind-inhibit.c`), which is what lets the helper stand in.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tracing::warn;
use trellis_proto::runtime_paths::write_private_atomic;

use crate::awake_reload::HOLD_TIMEOUT;
use crate::logind::LogindBus;
use crate::stay_awake::{InhibitCall, SleepBlocker as _, ThreadedSleepBlocker, read_capped};

/// What the lock covers.
pub const POWER_KEY_WHAT: &str = "handle-power-key";
/// The lock's reason, shown by `systemd-inhibit --list`.
pub const POWER_KEY_WHY: &str = "The power button opens the power menu";
/// The internal `trellis-awake` subcommand that holds the lock on its stdin.
pub const HOLD_COMMAND: &str = "hold-power-key";

/// How often the helper looks at the status file.
const HOLD_POLL: Duration = Duration::from_millis(100);
/// Largest status file read.
const MAX_STATUS_BYTES: u64 = 4096;

/// What the helper needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLockStatus {
    /// The compositor that wrote this; `None` between two compositors.
    pub compositor_pid: Option<u32>,
    /// The session process that starts the next compositor.
    pub session_pid: u32,
    /// Whether Trellis should handle the button.
    pub wanted: bool,
    /// Whether the compositor holds a lock of its own.
    pub held: bool,
}

/// Where [`KeyLockStatus`] is kept.
#[must_use]
pub fn status_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("trellis").join("power-key.json")
}

/// The compositor's lock on the power button.
#[derive(Debug)]
pub struct PowerKeyLock {
    blocker: ThreadedSleepBlocker,
    wanted: bool,
    runtime_dir: PathBuf,
    written: Option<KeyLockStatus>,
}

impl PowerKeyLock {
    /// A lock taken from the logind on `bus` once [`Self::sync`] says it is wanted.
    #[must_use]
    pub fn new(bus: LogindBus, runtime_dir: &Path) -> Self {
        Self::with_call(
            Arc::new(move || bus.inhibit(POWER_KEY_WHAT, POWER_KEY_WHY)),
            runtime_dir,
        )
    }

    /// As [`Self::new`], with `call` in place of logind.
    #[must_use]
    pub fn with_call(call: InhibitCall, runtime_dir: &Path) -> Self {
        Self {
            blocker: ThreadedSleepBlocker::with_call(call).covering(POWER_KEY_WHAT),
            wanted: false,
            runtime_dir: runtime_dir.to_path_buf(),
            written: None,
        }
    }

    /// Follows the config, collects logind's answer, and tells the helper. Call every pump.
    pub fn sync(&mut self, wanted: bool, now: Instant) {
        self.wanted = wanted;
        // Before the first request, so the helper can watch this process from the start.
        self.publish();
        self.blocker.set_wanted(wanted, now);
        self.blocker.poll(now);
        self.publish();
    }

    /// Whether the lock is held right now.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.blocker.is_held()
    }

    fn publish(&mut self) {
        self.write(KeyLockStatus {
            compositor_pid: Some(std::process::id()),
            session_pid: std::os::unix::process::parent_id(),
            wanted: self.wanted,
            held: self.blocker.is_held(),
        });
    }

    fn write(&mut self, status: KeyLockStatus) {
        if self.written == Some(status) {
            return;
        }
        let written = serde_json::to_vec(&status)
            .map_err(std::io::Error::other)
            .and_then(|json| write_private_atomic(&status_path(&self.runtime_dir), &json));
        match written {
            Ok(()) => self.written = Some(status),
            Err(err) => warn!(error = %err, "could not write the power button's status file"),
        }
    }

    /// Right before a reload exit: says that the next compositor is still to come, and returns
    /// a second copy of the lock for the helper, if one is held.
    #[must_use]
    pub fn hand_over(mut self) -> Option<OwnedFd> {
        let copy = self.blocker.share_lock()?;
        self.write(KeyLockStatus {
            compositor_pid: None,
            session_pid: std::os::unix::process::parent_id(),
            wanted: true,
            held: false,
        });
        Some(copy)
    }

    /// At logout: releases the lock and removes the status file, which also ends a helper.
    pub fn end_session(self) {
        let _ = std::fs::remove_file(status_path(&self.runtime_dir));
    }
}

/// Whether the helper may let go, given the status (`None`: no file) and a test for whether a
/// process is alive.
#[must_use]
pub fn hold_is_over(status: Option<&KeyLockStatus>, alive: impl Fn(u32) -> bool) -> bool {
    let Some(status) = status else {
        return true;
    };
    !status.wanted
        || status.held
        || !alive(status.session_pid)
        || status.compositor_pid.is_some_and(|pid| !alive(pid))
}

/// The helper: blocks until [`hold_is_over`] or [`HOLD_TIMEOUT`]. An unreadable file only waits.
pub fn hold_until_over(runtime_dir: &Path) {
    let path = status_path(runtime_dir);
    let deadline = Instant::now() + HOLD_TIMEOUT;
    let alive = |pid| i32::try_from(pid).is_ok_and(crate::persistence::process_alive);
    while Instant::now() < deadline {
        let status = match read_capped(&path, MAX_STATUS_BYTES) {
            Ok(text) => serde_json::from_str::<KeyLockStatus>(&text).map(Some).ok(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(None),
            Err(_) => None,
        };
        if status.is_some_and(|status| hold_is_over(status.as_ref(), alive)) {
            return;
        }
        std::thread::sleep(HOLD_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_holds_only_while_a_compositor_is_expected() {
        const WAITING: KeyLockStatus = KeyLockStatus {
            compositor_pid: None,
            session_pid: 1,
            wanted: true,
            held: false,
        };
        let starting = KeyLockStatus {
            compositor_pid: Some(2),
            ..WAITING
        };
        assert!(!hold_is_over(Some(&WAITING), |_| true));
        assert!(!hold_is_over(Some(&starting), |_| true));

        assert!(hold_is_over(None, |_| true), "logged out");
        assert!(hold_is_over(Some(&starting), |pid| pid != 2), "it crashed");
        for gone in [WAITING, starting] {
            assert!(
                hold_is_over(Some(&gone), |pid| pid != 1),
                "the session ended"
            );
        }
        let held = KeyLockStatus {
            held: true,
            ..starting
        };
        assert!(hold_is_over(Some(&held), |_| true));
        let off = KeyLockStatus {
            wanted: false,
            ..starting
        };
        assert!(hold_is_over(Some(&off), |_| true), "turned off");
    }
}
