//! Ends a provider when `trellis-ai` is killed.
//!
//! A SIGKILL, a crash or the kernel's out-of-memory killer gives `trellis-ai` no chance to end the
//! provider it runs ([`crate::watch`]). It would go on answering nobody, at the user's cost. So
//! each provider runs in the process group of a guard: a small shell script that waits at a pipe
//! from `trellis-ai`. The kernel closes the pipe when `trellis-ai` ends, however that happens, and
//! the guard then ends its own group: SIGTERM, and SIGKILL a second later.
//!
//! The guard is there before the provider, so there is no moment without it, and as long as it is
//! not reaped the kernel gives its group number to nobody else.
//!
//! # Research
//! - **`PR_SET_PDEATHSIG` (`prctl(2)`)** ends the direct child only. A CLI that starts itself
//!   again, and tools it left running, would stay.
//! - **`cgroup.kill` in a `systemd` scope** gets everything, but needs the user's `systemd` for
//!   each question, and `trellis-ai` also works without it.
//! - **POSIX `sh`**: `trap ''` ignores a signal, also in the programs started from there; `read`
//!   fails at the end of its input; `kill` with pid 0 signals the caller's own group.

use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};

/// A line means that all is well. Anything else is the end of `trellis-ai`.
const SCRIPT: &str = "trap '' TERM INT HUP
read -r line && exit 0
kill -TERM 0
sleep 1
kill -KILL 0";

/// Guards one process group. Dropped without [`Self::dismiss`], it ends the group.
#[derive(Debug)]
pub struct Guard {
    shell: Child,
    group: i32,
}

impl Guard {
    /// Starts one, which leads a new process group.
    ///
    /// # Errors
    /// The I/O error if it cannot be started.
    pub fn start() -> io::Result<Self> {
        let shell = Command::new("/bin/sh")
            .args(["-c", SCRIPT])
            // It needs nothing of the user's.
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let group = i32::try_from(shell.id()).map_err(io::Error::other)?;
        Ok(Self { shell, group })
    }

    /// The group to start the provider in ([`std::os::unix::process::CommandExt::process_group`]).
    #[must_use]
    pub const fn group(&self) -> i32 {
        self.group
    }

    /// The provider has ended and been waited for: what it left running is left alone.
    pub fn dismiss(mut self) {
        // It is gone already if the whole group was killed.
        if let Some(mut pipe) = self.shell.stdin.take() {
            let _ = pipe.write_all(b"done\n");
        }
        let _ = self.shell.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt as _;
    use std::time::{Duration, Instant};

    fn sleeper(guard: &Guard) -> io::Result<Child> {
        Command::new("sleep")
            .arg("60")
            .process_group(guard.group())
            .spawn()
    }

    #[test]
    fn without_a_word_it_ends_the_group() -> io::Result<()> {
        let guard = Guard::start()?;
        let mut provider = sleeper(&guard)?;
        assert!(provider.try_wait()?.is_none());
        let started = Instant::now();
        drop(guard);
        let ended = provider.wait()?;
        assert!(ended.signal().is_some(), "{ended}");
        assert!(started.elapsed() < Duration::from_secs(30));
        Ok(())
    }

    #[test]
    fn dismissed_it_leaves_the_group_alone() -> io::Result<()> {
        let guard = Guard::start()?;
        let mut left = sleeper(&guard)?;
        guard.dismiss();
        std::thread::sleep(Duration::from_millis(200));
        let running = left.try_wait()?.is_none();
        left.kill()?;
        left.wait()?;
        assert!(running);
        Ok(())
    }
}
