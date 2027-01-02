//! Ending one process, and certainly that one.
//!
//! The kernel gives the number of a process that ended to a new one. Between a person reading
//! "end process 4711?" and saying yes, 4711 may have become something else. So a process is named
//! by its number and the moment it started ([`Identity`]), and held by a file descriptor
//! (`pidfd_open(2)`) before that is compared: from then on the kernel itself makes sure that a
//! signal reaches this process or none.
//!
//! Whether a process *may* be ended is for the caller to decide. Here those that do not belong to
//! the user are refused. In `/proc` that includes processes of theirs that let nobody look into
//! them, such as `ssh-agent`.
//!
//! A process can become another program and stay the same process (`execve(2)`), so a caller that
//! showed its name compares that again.
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! earlyoom opens the descriptor before it sends the signal and waits on it; it asks (`SIGTERM`)
//! first and forces (`SIGKILL`) if that does not help in time. GNOME System Monitor and KDE's
//! process list send the signal to the number.

use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal, getuid, pidfd_open, pidfd_send_signal};

use crate::processes::{self, Identity};

/// Why a process cannot be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// It has ended.
    Ended,
    /// It belongs to somebody else, or lets nobody look into it.
    NotYours,
}

/// A process that signals reach for certain.
#[derive(Debug)]
pub struct Held {
    fd: OwnedFd,
}

impl Held {
    /// Takes hold of `who`, as listed in `proc`.
    ///
    /// # Errors
    /// [`Gone`], also if its number belongs to another process by now.
    pub fn open(proc: &Path, who: Identity) -> Result<Self, Gone> {
        let number = i32::try_from(who.id).map_err(|_| Gone::Ended)?;
        let pid = Pid::from_raw(number).ok_or(Gone::Ended)?;
        let fd = pidfd_open(pid, PidfdFlags::empty()).map_err(|_| Gone::Ended)?;
        // Only now, as the number cannot change hands any more without `fd` noticing.
        let process = processes::one(proc, who.id).ok_or(Gone::Ended)?;
        if process.identity() != who {
            return Err(Gone::Ended);
        }
        if process.user != getuid().as_raw() {
            return Err(Gone::NotYours);
        }
        Ok(Self { fd })
    }

    /// Asks it to end, which lets it save and tidy up. Returns whether that could be
    /// sent, which is also so for one that has ended and is still listed.
    #[must_use]
    pub fn ask(&self) -> bool {
        pidfd_send_signal(&self.fd, Signal::TERM).is_ok()
    }

    /// Ends it at once; what it had not saved is lost. Returns whether it was still there.
    #[must_use]
    pub fn force(&self) -> bool {
        pidfd_send_signal(&self.fd, Signal::KILL).is_ok()
    }

    /// Waits until it has ended, but at most `time`. Returns whether it has.
    #[must_use]
    pub fn wait(&self, time: Duration) -> bool {
        let time = Timespec {
            tv_sec: i64::try_from(time.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(time.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&self.fd, PollFlags::IN)];
        poll(&mut fds, Some(&time)).is_ok_and(|ready| ready > 0)
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROC: &str = "/proc";
    const SOON: Duration = Duration::from_secs(5);

    /// A process of the test's own, ended with it.
    struct Own(Child);

    impl Own {
        fn start(script: &str) -> std::io::Result<Self> {
            Command::new("sh").args(["-c", script]).spawn().map(Self)
        }

        fn identity(&self) -> Option<Identity> {
            processes::one(Path::new(PROC), self.0.id()).map(|p| p.identity())
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_process_that_is_asked_ends() -> TestResult {
        let own = Own::start("exec sleep 60")?;
        let who = own.identity().ok_or("not running")?;
        let held = Held::open(Path::new(PROC), who).map_err(|e| format!("{e:?}"))?;
        assert!(!held.wait(Duration::from_millis(20)), "nobody asked it");
        assert!(held.ask());
        assert!(held.wait(SOON));
        Ok(())
    }

    #[test]
    fn one_that_does_not_listen_is_forced() -> TestResult {
        let mut own = Own::start("trap '' TERM; while :; do sleep 0.05; done")?;
        std::thread::sleep(Duration::from_millis(200));
        let who = own.identity().ok_or("not running")?;
        let held = Held::open(Path::new(PROC), who).map_err(|e| format!("{e:?}"))?;
        assert!(held.ask());
        assert!(!held.wait(Duration::from_millis(300)), "it ignores that");
        assert!(held.force() && held.wait(SOON));
        own.0.wait()?;
        assert!(!held.ask(), "it is gone, and so is its number");
        Ok(())
    }

    #[test]
    fn a_number_used_again_is_another_process() -> TestResult {
        let own = Own::start("exec sleep 60")?;
        let who = own.identity().ok_or("not running")?;
        let before = Identity {
            started: who.started.saturating_sub(1),
            ..who
        };
        let held = Held::open(Path::new(PROC), before);
        assert_eq!(held.map(|_| ()), Err(Gone::Ended));
        Ok(())
    }

    #[test]
    fn those_of_others_are_left_alone() {
        // Number 1 belongs to root, or to the test itself in a container.
        let first = processes::one(Path::new(PROC), 1);
        if let Some(first) = first.filter(|p| p.user != getuid().as_raw()) {
            let held = Held::open(Path::new(PROC), first.identity());
            assert_eq!(held.map(|_| ()), Err(Gone::NotYours));
        }
    }
}
