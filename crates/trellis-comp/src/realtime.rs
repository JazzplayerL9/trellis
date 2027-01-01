//! The compositor goes first when programs compete for the processor.
//!
//! Drawing a picture takes about a millisecond, but on a busy computer (a compiler on every core)
//! the compositor waited for its turn: measured on a laptop, 5.4 seconds of waiting for 31.6 of
//! work, and rounds of 40 to 90 ms. With realtime priority it runs as soon as it has something to
//! do, and sleeps again.
//!
//! # Rules
//! - **Only this thread:** programs and threads that are started from it are ordinary ones
//!   (`SCHED_RESET_ON_FORK`), or a game could take the computer away from everything else.
//! - **The lowest realtime priority**, below sound servers.
//! - **Never needed:** where the system does not allow it, everything works as before. It takes
//!   `RLIMIT_RTPRIO` (the group `realtime` on Arch) or `CAP_SYS_NICE`.
//! - If the compositor hangs in a loop, its wrapper, an ordinary process on another core, ends it
//!   ([`crate::hang_watch`]).
//!
//! # Research
//! - **`KWin`** (`src/utils/realtime.cpp`; GPL-2.0-or-later, read, no code taken): `SCHED_RR` at the
//!   lowest priority, reset on fork. Followed.
//! - **sway** (`sway/realtime.c`; MIT, read, no code taken): the same, with a fork handler in place
//!   of the flag; a fork handler is not run for every way to start a program.
//! - **niri** (`src/main.rs`; GPL-3.0, read): does not do it there.

use std::io;

use tracing::info;

/// [`go_first`], or a line in the log why not.
pub fn go_first_if_allowed() {
    match go_first() {
        Ok(()) => info!("the compositor goes first when the processor is busy"),
        Err(err) => {
            info!(error = %err, "no realtime priority; the picture may stutter under load");
        }
    }
}

/// Gives the calling thread realtime priority.
///
/// # Errors
/// If the system does not allow it. Nothing has changed then.
pub fn go_first() -> io::Result<()> {
    // SAFETY: takes a plain number and touches no memory.
    let priority = unsafe { libc::sched_get_priority_min(libc::SCHED_RR) };
    if priority < 0 {
        return Err(io::Error::last_os_error());
    }
    let wanted = libc::sched_param {
        sched_priority: priority,
    };
    let policy = libc::SCHED_RR | libc::SCHED_RESET_ON_FORK;
    // SAFETY: `wanted` lives through the call, which only reads it; 0 is the calling thread.
    if unsafe { libc::sched_setscheduler(0, policy, &raw const wanted) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> i32 {
        // SAFETY: takes a plain number and touches no memory; 0 is the calling thread.
        unsafe { libc::sched_getscheduler(0) }
    }

    #[test]
    fn only_the_thread_that_asks_goes_first() -> Result<(), Box<dyn std::error::Error>> {
        // On a thread of its own: the other tests stay as they are.
        let checked = std::thread::spawn(|| -> io::Result<()> {
            if let Err(err) = go_first() {
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(policy(), libc::SCHED_OTHER, "nothing changed");
                return Ok(());
            }
            assert_eq!(policy(), libc::SCHED_RR | libc::SCHED_RESET_ON_FORK);
            let other = std::thread::spawn(policy).join();
            assert_eq!(other.ok(), Some(libc::SCHED_OTHER));
            // Field 41 of `stat` is the policy, field 2 a name in brackets.
            let child = std::process::Command::new("cat")
                .arg("/proc/self/stat")
                .output()?;
            let stat = String::from_utf8_lossy(&child.stdout).into_owned();
            let after_name = stat.rsplit(')').next().unwrap_or_default();
            assert_eq!(after_name.split_whitespace().nth(38), Some("0"), "{stat}");
            Ok(())
        });
        checked.join().map_err(|_| "the thread failed")??;
        Ok(())
    }
}
