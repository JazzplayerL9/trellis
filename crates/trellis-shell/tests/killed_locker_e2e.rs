//! `trellis-shell --lock` and `trellis-safe-shell --lock`, killed: the session stays locked and
//! the program can be started again. The compositor and the supervisor start the lock this way.

#[path = "../../trellis-lock/tests/locker/mod.rs"]
mod locker;

use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_shell_leaves_the_session_locked_when_it_dies() -> TestResult {
    let program = Path::new(env!("CARGO_BIN_EXE_trellis-shell"));
    locker::stays_locked_when_killed("shell-lock", program, &["--lock"])
}

#[test]
fn the_safe_shell_leaves_the_session_locked_when_it_dies() -> TestResult {
    let program = Path::new(env!("CARGO_BIN_EXE_trellis-safe-shell"));
    locker::stays_locked_when_killed("safe-lock", program, &["--lock"])
}
