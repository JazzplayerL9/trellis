//! Whether the AI may work right now, as the gateway sees it.
//!
//! `trellis-ai` already ends its provider, and the gateway with it, when Privacy Blackout or
//! the lock begins. The gateway asks for itself too: it is the one that acts, it can outlive
//! whoever started it, and a lock need not turn blackout on (`blackout_on_screen_lock`).

use std::path::PathBuf;
use std::time::Duration;

use trellis_client::Answer;

/// How often the state is read while a call is under way.
const POLL: Duration = Duration::from_secs(1);

/// How long to wait before asking a supervisor again that did not answer.
const RETRY_AFTER: Duration = Duration::from_millis(250);

/// What the model is told when nothing may be done.
pub const PAUSED: &str = "Privacy Blackout is on, the session is locked, or the desktop's state \
cannot be read, so nothing was done.";

/// Reads the privacy state from the supervisor.
#[derive(Debug, Clone)]
pub struct Guard {
    socket: PathBuf,
    in_session: bool,
}

impl Guard {
    /// Asks the supervisor at `socket`. `in_session` says that there has to be one; without it
    /// a missing socket means no desktop is running, which is fine.
    #[must_use]
    pub const fn new(socket: PathBuf, in_session: bool) -> Self {
        Self { socket, in_session }
    }

    /// `None` if there was no usable answer.
    async fn read(&self) -> Option<bool> {
        match trellis_client::query(&self.socket).await {
            Ok(Answer::Snapshot(state)) => {
                Some(!state.privacy.active && !state.privacy.session_locked)
            }
            Ok(Answer::Blackout) => Some(false),
            Ok(Answer::NoSession) => (!self.in_session).then_some(true),
            Err(error) => {
                tracing::warn!(%error, "cannot read the privacy state");
                None
            }
        }
    }

    /// Whether work may go on. A supervisor that gives no answer twice counts as a no.
    pub async fn is_clear(&self) -> bool {
        if let Some(clear) = self.read().await {
            return clear;
        }
        tokio::time::sleep(RETRY_AFTER).await;
        self.read().await.unwrap_or(false)
    }

    /// Resolves once work may not go on any more.
    pub async fn until_paused(&self) {
        while self.is_clear().await {
            tokio::time::sleep(POLL).await;
        }
    }
}
