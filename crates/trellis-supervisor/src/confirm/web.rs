//! The web lookups of a question, and what the conversation has read from the web.

use std::io;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;

use tokio::sync::{mpsc, watch};
use trellis_proto::web::{Lane, WebEvent};
use trellis_proto::{ActionError, ActionErrorCode, SupervisorEvent};

use super::ConfirmDesk;

/// The file that marks a conversation that has read from the web, beside what the user agreed to
/// ([`crate::consent`]).
pub const WEB_READ_FILE: &str = "web-read";

/// Most lookups for one question.
pub const MAX_LOOKUPS: u32 = 2;

/// Most actions on the desktop for one question once the conversation has read from the web.
pub const MAX_ACTIONS_AFTER_WEB: u32 = 6;

fn refused(code: ActionErrorCode, why: &str) -> ActionError {
    ActionError::new(code, why)
}

/// A lookup under way. Dropping it lets the question have another, or a proposal.
#[derive(Debug)]
pub struct Lookup {
    desk: ConfirmDesk,
    token: String,
    lane: Lane,
    first: bool,
    events: mpsc::UnboundedSender<SupervisorEvent>,
    alive: watch::Receiver<()>,
}

impl Lookup {
    /// What may be looked up.
    #[must_use]
    pub const fn lane(&self) -> &Lane {
        &self.lane
    }

    /// Whether it is the first one of its question.
    #[must_use]
    pub const fn is_first(&self) -> bool {
        self.first
    }

    /// Tells the user.
    pub fn tell(&self, event: WebEvent) {
        let _ = self.events.send(SupervisorEvent::Web(event));
    }

    /// Resolves when it has to stop: the question is over (Stop, a new question, the panel
    /// closed, lock, blackout), or the user turned lookups off.
    pub fn over(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut alive = self.alive.clone();
        async move { while alive.changed().await.is_ok() {} }
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        if let Some(question) = &mut self.desk.state().question
            && question.token == self.token
        {
            question.looking = false;
        }
    }
}

impl ConfirmDesk {
    /// Begins a lookup for question `token`. From now on the conversation counts as one that
    /// has read from the web, whatever comes of it.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn begin_lookup(&self, token: &str) -> Result<Lookup, ActionError> {
        let mut state = self.state();
        let question = state
            .question
            .as_mut()
            .filter(|q| q.token == token)
            .ok_or_else(|| {
                refused(
                    ActionErrorCode::Unsupported,
                    "The web can only be searched in answer to the question the Trellis chat \
                     panel is showing, and it is closed or shows another one.",
                )
            })?;
        if question.pending.is_some() {
            return Err(refused(
                ActionErrorCode::RateLimited,
                "A proposal is waiting for the user's decision. Finish your reply.",
            ));
        }
        if question.looking {
            return Err(refused(
                ActionErrorCode::RateLimited,
                "A web lookup is already under way.",
            ));
        }
        let Some(lane) = question.lane.clone() else {
            return Err(refused(
                ActionErrorCode::NotAllowed,
                "Only what the user types in the chat panel is looked up on the web. This message \
                 was pasted, spoken or recalled, at least in part, or has a number in it that a \
                 reply showed first. Tell the user that they can type their question.",
            ));
        };
        if question.lookups >= MAX_LOOKUPS {
            return Err(refused(
                ActionErrorCode::RateLimited,
                "That is enough looking up for one question. Answer with what you have.",
            ));
        }
        if self.set_web_mark().is_err() {
            return Err(refused(
                ActionErrorCode::Failed,
                "The web cannot be used: Trellis cannot write to its own folder. Tell the user.",
            ));
        }
        question.lookups += 1;
        question.looking = true;
        let lookup = Lookup {
            desk: self.clone(),
            token: token.to_owned(),
            lane,
            first: question.lookups == 1,
            events: question.events.clone(),
            alive: question.alive.subscribe(),
        };
        state.web_read = true;
        drop(state);
        Ok(lookup)
    }

    /// Ends the lookup under way, if there is one.
    pub fn end_lookups(&self) {
        if let Some(question) = &mut self.state().question {
            question.alive = watch::channel(()).0;
        }
    }

    /// Whether the AI's conversation has read from the web, or may have.
    #[must_use]
    pub fn has_read_web(&self) -> bool {
        self.state().web_read
    }

    /// Keeps in the file `mark` that it has: the conversation goes on when this program is
    /// started again. One that is there already counts, whatever it holds.
    #[must_use]
    pub fn with_web_mark(mut self, mark: Option<PathBuf>) -> Self {
        let there = mark.as_ref().is_some_and(|mark| {
            !matches!(mark.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
        });
        self.state().web_read |= there;
        self.web_mark = mark;
        self
    }

    fn set_web_mark(&self) -> io::Result<()> {
        let Some(mark) = &self.web_mark else {
            return Ok(());
        };
        if let Some(dir) = mark.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(mark)
            .map(drop)
    }

    /// If it cannot be removed, the next start is too careful, no more.
    pub(super) fn clear_web_mark(&self) {
        if let Some(mark) = &self.web_mark {
            let _ = std::fs::remove_file(mark);
        }
    }

    /// Counts an action on the desktop, if the conversation has read from the web.
    ///
    /// # Errors
    /// [`ActionErrorCode::RateLimited`] after [`MAX_ACTIONS_AFTER_WEB`] for one question.
    pub fn count_after_web(&self) -> Result<(), ActionError> {
        let mut state = self.state();
        if !state.web_read {
            return Ok(());
        }
        if state.actions >= MAX_ACTIONS_AFTER_WEB {
            return Err(refused(
                ActionErrorCode::RateLimited,
                "This conversation has read from the web, so only a few things can be done on the \
                 desktop for each question, and that was enough. The user can ask again.",
            ));
        }
        state.actions += 1;
        drop(state);
        Ok(())
    }
}
