//! Keeps the machine awake while the compositor restarts itself (`trellis-reload`).
//!
//! The logind inhibitor behind the `sleep` level is a file descriptor in the `--drm` process.
//! A reload ends that process, and until the next one has asked logind again, a closed lid
//! would suspend the machine. So right before a reload exit the compositor starts a small
//! helper, `trellis-awake hold-for-reload`, with a duplicate of the descriptor as its stdin.
//! logind drops an inhibitor only when *every* copy of its descriptor is closed.
//!
//! The helper exits, closing its copy, as soon as one of these is true ([`hold_is_over`]):
//! - the new compositor holds its own inhibitor;
//! - stay-awake is no longer at `sleep` (turned off by hand, or by the battery valve);
//! - the status file is gone (logout), or the compositor that wrote it has died;
//! - [`HOLD_TIMEOUT`] has passed, whatever happened.
//!
//! # Why a helper and not the session wrapper
//! `trellis-comp --session` outlives reloads too, but passing it a descriptor obtained later
//! needs a second channel with `SCM_RIGHTS`, and it would then have to be told about every
//! release. The helper needs neither, cannot outlive its timeout, and also works under a
//! wrapper started by an older version, which only a new login replaces.
//!
//! # Research (Rule #5)
//! - **systemd** `INHIBITOR_LOCKS` (`systemd.io/INHIBITOR_LOCKS`, public documentation): "the
//!   lock is released the moment the file descriptor is closed", and duplicates keep it.
//! - **`systemd-inhibit`** (LGPL-2.1-or-later, behaviour only): a process whose only job is to
//!   hold the descriptor while something else runs.
//!
//! No code was copied from either.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trellis_proto::stay_awake::AwakeStatus;

use crate::stay_awake::read_status;

/// The internal `trellis-awake` subcommand that holds the inhibitor on its stdin.
pub const HOLD_COMMAND: &str = "hold-for-reload";

/// The helper never holds the inhibitor longer than this. Longer than
/// [`crate::stay_awake::SLEEP_BLOCK_RETRY`], so a new compositor whose first request to logind
/// failed can still take over.
pub const HOLD_TIMEOUT: Duration = Duration::from_secs(45);

/// How often the helper looks at the status file.
const HOLD_POLL: Duration = Duration::from_millis(100);

/// Whether the helper may let go, given the status file (`None`: there is none) and a test for
/// whether a process is alive.
#[must_use]
pub fn hold_is_over(status: Option<&AwakeStatus>, alive: impl Fn(u32) -> bool) -> bool {
    let Some(status) = status else {
        return true;
    };
    if !status.level.blocks_sleep() {
        return true;
    }
    // No pid: still between the two compositors.
    status
        .compositor_pid
        .is_some_and(|pid| status.sleep_inhibitor_held || !alive(pid))
}

/// Blocks until [`hold_is_over`] or `timeout`. An unreadable status file only waits.
pub fn hold_until_over(runtime_dir: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let alive = |pid| i32::try_from(pid).is_ok_and(crate::persistence::process_alive);
    while Instant::now() < deadline {
        if let Ok(status) = read_status(runtime_dir)
            && hold_is_over(status.as_ref(), alive)
        {
            return;
        }
        std::thread::sleep(HOLD_POLL);
    }
}

/// `trellis-awake` next to the running `trellis-comp`, else whatever `$PATH` finds.
#[must_use]
pub fn helper_program() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("trellis-awake")))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("trellis-awake"))
}

/// Starts the helper with `lock` as its stdin. When this returns `Ok`, the helper has its copy.
///
/// # Errors
/// Returns the I/O error if `program` cannot be started.
pub fn spawn_holder(program: &Path, runtime_dir: &Path, lock: OwnedFd) -> std::io::Result<Child> {
    spawn_holder_for(HOLD_COMMAND, program, runtime_dir, lock)
}

/// As [`spawn_holder`], for the lock that `command` holds ([`HOLD_COMMAND`] or
/// [`crate::power_key_lock::HOLD_COMMAND`]).
///
/// # Errors
/// Returns the I/O error if `program` cannot be started.
pub fn spawn_holder_for(
    command: &str,
    program: &Path,
    runtime_dir: &Path,
    lock: OwnedFd,
) -> std::io::Result<Child> {
    Command::new(program)
        .arg(command)
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdin(Stdio::from(lock))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use trellis_proto::stay_awake::StayAwakeLevel;

    #[test]
    fn the_hold_outlasts_a_second_request_to_logind() {
        assert!(HOLD_TIMEOUT >= crate::stay_awake::SLEEP_BLOCK_RETRY + Duration::from_secs(10));
    }

    #[test]
    fn the_hold_ends_when_the_new_compositor_holds_or_nobody_wants_it() {
        let status = |level, compositor_pid, held| AwakeStatus {
            level,
            compositor_pid,
            sleep_inhibitor_held: held,
            ..AwakeStatus::default()
        };
        let sleep = StayAwakeLevel::Sleep;
        for (status, alive, over) in [
            // The old compositor's note still says "held": that is the lock we are keeping.
            (Some(status(sleep, None, true)), true, false),
            (Some(status(sleep, Some(7), false)), true, false),
            (Some(status(sleep, Some(7), true)), true, true),
            (Some(status(sleep, Some(7), false)), false, true),
            (
                Some(status(StayAwakeLevel::Off, Some(7), false)),
                true,
                true,
            ),
            (Some(status(StayAwakeLevel::Idle, None, false)), true, true),
            (None, true, true),
        ] {
            assert_eq!(
                hold_is_over(status.as_ref(), |_| alive),
                over,
                "{status:?} alive={alive}"
            );
        }
    }
}
