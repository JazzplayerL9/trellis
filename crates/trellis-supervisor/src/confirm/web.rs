//! The web lookups of a question, and what the conversation has read from the web.

use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use tokio::sync::{mpsc, watch};
use trellis_proto::ai_conversation;
use trellis_proto::web::{Lane, WebEvent};
use trellis_proto::{ActionError, ActionErrorCode, SupervisorEvent};

use super::{ConfirmDesk, State};

/// Most conversations remembered. Only two can still be gone on with, the one under way and the
/// one before it ([`ai_conversation`]), so an older one is not missed.
const MAX_READ: usize = 16;

/// The conversations that hold text from the web, by their numbers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct WebRead {
    /// The newest last.
    ids: Vec<u64>,
    /// The file cannot be read: any conversation may be one.
    any: bool,
}

impl WebRead {
    fn read(mark: &Path) -> Self {
        let ids = match std::fs::read_to_string(mark) {
            Ok(text) => text.lines().map(|line| line.parse().ok()).collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        };
        Self {
            any: ids.is_none(),
            ids: ids.unwrap_or_default(),
        }
    }

    /// `None`: which one it is cannot be told.
    fn has(&self, conversation: Option<u64>) -> bool {
        self.any || conversation.map_or(!self.ids.is_empty(), |id| self.ids.contains(&id))
    }

    fn add(&mut self, conversation: u64) {
        self.ids.retain(|id| *id != conversation);
        self.ids.push(conversation);
        let extra = self.ids.len().saturating_sub(MAX_READ);
        self.ids.drain(..extra);
    }

    /// Replaces the file, unless it is one that could not be read.
    fn write(&self, mark: &Path) -> io::Result<()> {
        if self.any {
            return Ok(());
        }
        if let Some(dir) = mark.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let new = mark.with_extension("new");
        let text: String = self
            .ids
            .iter()
            .fold(String::new(), |all, id| all + &id.to_string() + "\n");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(new, mark)
    }
}

/// The file with the conversations that have read from the web, beside what the user agreed to
/// ([`crate::consent`]): their numbers, one on a line.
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
        let State {
            question, web_read, ..
        } = &mut *state;
        let question = question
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
        let Some(conversation) = self.conversation() else {
            return Err(refused(
                ActionErrorCode::Failed,
                "The web cannot be used: Trellis cannot tell which conversation this is. Tell \
                 the user.",
            ));
        };
        let mut read = web_read.clone();
        read.add(conversation);
        if !self.keeps(&read) {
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
        *web_read = read;
        drop(state);
        Ok(lookup)
    }

    /// Whether `read` was written down, where that is wanted.
    fn keeps(&self, read: &WebRead) -> bool {
        let kept = self.web_mark.as_ref().map(|mark| read.write(mark));
        kept.is_none_or(|kept| kept.is_ok())
    }

    /// From now on the conversation counts as one that has read from the web: it is about to get
    /// other text that strangers may have written.
    ///
    /// # Errors
    /// It cannot be noted, so the text must not be handed out.
    pub fn note_strangers_text(&self) -> Result<(), ActionError> {
        let failed = || {
            refused(
                ActionErrorCode::Failed,
                "This cannot be read: Trellis cannot tell or note which conversation this is. \
                 Tell the user.",
            )
        };
        let conversation = self.conversation().ok_or_else(failed)?;
        let mut state = self.state();
        let mut read = state.web_read.clone();
        read.add(conversation);
        if !self.keeps(&read) {
            return Err(failed());
        }
        state.web_read = read;
        drop(state);
        Ok(())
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
        let state = self.state();
        self.is_marked(&state)
    }

    /// Keeps the conversations that have read from the web in the file `mark`: they go on when
    /// this program is started again. `conversations` is the folder `trellis-ai` keeps them in
    /// ([`ai_conversation`]), which tells which one is under way. Without it all count as one.
    #[must_use]
    pub fn with_web_mark(mut self, mark: Option<PathBuf>, conversations: Option<PathBuf>) -> Self {
        if let Some(mark) = &mark {
            self.state().web_read = WebRead::read(mark);
        }
        self.web_mark = mark;
        self.conversations = conversations;
        self
    }

    fn is_marked(&self, state: &State) -> bool {
        // Whatever becomes of the folder while a question is answered.
        state.question.as_ref().is_some_and(|q| q.lookups > 0)
            || state.web_read.has(self.conversation())
    }

    /// The number of the conversation under way, if it can be told.
    pub(super) fn conversation(&self) -> Option<u64> {
        self.conversations
            .as_ref()
            .map_or(Some(0), |dir| ai_conversation::id(dir))
    }

    /// Counts an action on the desktop, if the conversation has read from the web.
    ///
    /// # Errors
    /// [`ActionErrorCode::RateLimited`] after [`MAX_ACTIONS_AFTER_WEB`] for one question.
    pub fn count_after_web(&self) -> Result<(), ActionError> {
        let mut state = self.state();
        if !self.is_marked(&state) {
            return Ok(());
        }
        if state.actions >= MAX_ACTIONS_AFTER_WEB {
            return Err(refused(
                ActionErrorCode::RateLimited,
                "This conversation has read from the web or a log, so only a few things can be done on the \
                 desktop for each question, and that was enough. The user can ask again.",
            ));
        }
        state.actions += 1;
        drop(state);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one before can still be gone on with after the new one has read the web, too.
    #[test]
    fn a_second_conversation_does_not_clear_the_first() {
        let mut read = WebRead::default();
        read.add(1);
        read.add(2);
        assert!(read.has(Some(1)) && read.has(Some(2)));
        assert!(!read.has(Some(3)));
        // The oldest goes first, and one that reads again is not the oldest any more.
        read.add(1);
        let last = 2 + MAX_READ as u64;
        (3..last).for_each(|id| read.add(id));
        assert_eq!(read.ids.len(), MAX_READ);
        assert!(!read.has(Some(2)) && read.has(Some(1)) && read.has(Some(last - 1)));
    }
}
