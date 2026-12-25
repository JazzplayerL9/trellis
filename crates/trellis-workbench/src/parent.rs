//! Notices that the program that started the server is gone.
//!
//! The end of its input tells the server that the client hung up. That signal is missing if the
//! client was killed while some other process still holds the pipe open, for example a child
//! that inherited it. The kernel then gives the server another parent, which is what this
//! module looks for.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **`getppid(2)`**: the parent of an orphan is the nearest subreaper or `init`, so any
//!   change means that the first parent has ended.
//! * **`PR_SET_PDEATHSIG` (`prctl(2)`)** was not used: it fires when the *thread* that started
//!   the child ends, and the client may start its servers from a thread that does not last. A
//!   signal would also skip the orderly end that takes `SolidCraft` along.

use std::time::Duration;

use rustix::process::{Pid, getppid};

/// How often the parent is looked at.
const INTERVAL: Duration = Duration::from_secs(1);

/// The program that started this one, as it was when this was made.
#[derive(Debug, Clone, Copy)]
pub struct Parent(Option<Pid>);

impl Parent {
    /// The parent now. Taken first thing, before it can end unnoticed.
    #[must_use]
    pub fn now() -> Self {
        Self(getppid())
    }

    /// Returns once the parent has ended.
    pub async fn ended(self) {
        while getppid() == self.0 {
            tokio::time::sleep(INTERVAL).await;
        }
    }
}
