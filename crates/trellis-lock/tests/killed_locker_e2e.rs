//! `trellis-lock`, killed: the session stays locked and the program can be started again.

mod locker;

use std::path::Path;

#[test]
fn trellis_lock_leaves_the_session_locked_when_it_dies() -> Result<(), Box<dyn std::error::Error>> {
    let program = Path::new(env!("CARGO_BIN_EXE_trellis-lock"));
    locker::stays_locked_when_killed("lock", program, &[])
}
