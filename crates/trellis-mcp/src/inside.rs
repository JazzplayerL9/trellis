//! Knowing when everything a server started is gone.
//!
//! A server held to [`Limits`](crate::launch::Limits) runs in a process namespace of its own,
//! made by `unshare(1)`. The kernel ends every process in it when the first one ends, whatever
//! signals they ignore and whatever session they moved to. A systemd scope alone does not do
//! that: it has no main process, and goes on for as long as anything in it runs.
//!
//! The chain on an end: `SIGKILL` to `unshare`, the parent-death signal to the first process in
//! the namespace, and the kernel to all others. That holds too when this program is killed
//! together with `unshare` (the end of a question kills the whole process group). It takes a
//! moment, which [`Inside`] waits for, so that nothing is written after the server counts as
//! ended.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **`pid_namespaces(7)`**: the end of a namespace's first process kills the others with
//!   `SIGKILL`, and it counts as ended only once they are gone.
//! * **`unshare(1)`** (util-linux): `--kill-child` sets the parent-death signal of the first one.
//! * **`pidfd_open(2)`**: the handle becomes readable when the process has ended, and never
//!   means another one that got its number.

use std::os::fd::OwnedFd;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::McpError;

/// How long the end of a namespace is waited for.
const PATIENCE: Duration = Duration::from_secs(3);

/// The first process in a server's namespace. Dropping it waits, for a while, until the
/// namespace is empty; drop or kill the process outside it first.
#[derive(Debug)]
pub struct Inside(OwnedFd);

impl Inside {
    /// The one that process `outside`, an `unshare --fork`, started.
    ///
    /// # Errors
    /// [`McpError::Launch`] if there is not exactly one.
    pub fn of(outside: u32) -> Result<Self, McpError> {
        let list = format!("/proc/{outside}/task/{outside}/children");
        let children = std::fs::read_to_string(list)?;
        let only = match children.split_whitespace().collect::<Vec<_>>().as_slice() {
            [one] => one.parse().ok().and_then(Pid::from_raw),
            _ => None,
        };
        let only = only.ok_or_else(|| McpError::Launch("no process namespace".to_owned()))?;
        let handle = pidfd_open(only, PidfdFlags::empty()).map_err(std::io::Error::from)?;
        Ok(Self(handle))
    }

    /// Waits until every process in the namespace is gone.
    ///
    /// # Errors
    /// [`McpError::Launch`] if some are still there after three seconds.
    pub fn gone(&self) -> Result<(), McpError> {
        let limit = Timespec::try_from(PATIENCE).ok();
        let mut handle = [PollFd::new(&self.0, PollFlags::IN)];
        match poll(&mut handle, limit.as_ref()) {
            Ok(1..) => Ok(()),
            _ => Err(McpError::Launch("the last server has not ended".to_owned())),
        }
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        if let Err(error) = self.gone() {
            tracing::warn!(%error, "processes of an MCP server may be left");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn a_namespace_is_gone_only_after_its_end() -> Result<(), Box<dyn std::error::Error>> {
        let mut outside = Command::new("/usr/bin/unshare")
            .args(["--user", "--map-current-user", "--pid", "--fork"])
            .args(["--kill-child=KILL", "--", "/bin/sh", "-c"])
            .arg("trap '' TERM HUP; echo up; read -r _")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut up = String::new();
        BufReader::new(outside.stdout.take().ok_or("no stdout")?).read_line(&mut up)?;
        let inside = Inside::of(outside.id())?;
        assert!(inside.gone().is_err(), "it still runs");
        outside.kill()?;
        outside.wait()?;
        assert!(inside.gone().is_ok());
        assert!(Inside::of(std::process::id()).is_err(), "no namespace here");
        Ok(())
    }
}
