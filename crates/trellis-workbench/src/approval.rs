//! Asking the user about one call.
//!
//! A call that needs approval becomes a [`ProposedCall`]: what would be done, with the bytes it
//! would be done with, and the [`WorkshopCall`] that describes it on the card. An [`Approver`]
//! sees only the description and gives back what was approved. The gateway then carries out the
//! call it kept, never anything sent again, and only if the two are equal.
//!
//! [`Cards`] asks through the supervisor, which shows the card in the chat panel
//! ([`trellis_proto::confirm`]), if the panel is what asked the question. A workshop chat
//! started anywhere else has [`NoCards`]: every call that needs approval is refused.
//!
//! # What an approver must hold to
//! * Dropping the future of [`Approver::ask`] withdraws the card: the chat was stopped, the
//!   session locked, or the panel closed.
//! * Declined and expired are the same answer, [`Decision::NotApproved`]: the model gets no
//!   hint about why.
//! * One approval, one call. There is no way to approve anything in advance.

use std::path::PathBuf;

use sha2::{Digest as _, Sha256};
use trellis_proto::ActionErrorCode;
use trellis_proto::workshop_call::{FileContent, WorkshopCall, WorkshopStep};

use crate::confined::{FileId, RelPath};
use crate::project::hex;

/// What the model is told when the user did not approve, whatever the reason.
pub const NOT_APPROVED: &str = "The user did not approve this, so nothing was done. Do not try \
it again unless they ask for it.";

/// What the model is told when there is nobody to ask.
pub const NOT_AVAILABLE: &str = "This needs the user's approval on a card, which only the Trellis \
chat panel can show while it is open on this question, so nothing was done. Tell the user.";

/// What the model is told when this question gets no more cards.
pub const NO_MORE: &str = "Nothing more can be approved in answer to this question, so nothing \
was done. Finish your reply and say what is left; the user can ask again.";

/// What will be done when the user agrees. Holds everything it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Replace the project file `path`, which is `old`, with `bytes`.
    Overwrite {
        /// Which file.
        path: RelPath,
        /// Its new content.
        bytes: Vec<u8>,
        /// What it was when the user was asked.
        old: FileId,
    },
    /// Delete the project file `path`, which is `old`.
    Delete {
        /// Which file.
        path: RelPath,
        /// What it was when the user was asked.
        old: FileId,
    },
    /// Give `SolidCraft` a copy of the project file `path`, whose content is `bytes`.
    OpenInCad {
        /// Which file.
        path: RelPath,
        /// Its content.
        bytes: Vec<u8>,
    },
    /// Write `bytes`, exported by `SolidCraft`, to the project file `path`.
    ExportFromCad {
        /// Which file.
        path: RelPath,
        /// Its content.
        bytes: Vec<u8>,
        /// The file it replaces, if there is one.
        old: Option<FileId>,
    },
}

/// A call waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedCall {
    action: Action,
    shown: WorkshopCall,
}

fn size(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

fn content(bytes: &[u8]) -> FileContent {
    FileContent {
        bytes: size(bytes),
        sha256: hex(&Sha256::digest(bytes)),
    }
}

impl ProposedCall {
    /// Describes `action` in the project folder `folder` for the user.
    ///
    /// # Errors
    /// A sentence for the model if a name cannot be shown exactly as it is.
    pub fn new(folder: &str, action: Action) -> Result<Self, String> {
        let (path, step, old) = match &action {
            Action::Overwrite { path, bytes, old } => (
                path,
                WorkshopStep::Overwrite {
                    content: content(bytes),
                    replaces: old.size,
                },
                Some(old),
            ),
            Action::Delete { path, old } => {
                (path, WorkshopStep::Delete { size: old.size }, Some(old))
            }
            Action::OpenInCad { path, bytes } => (
                path,
                WorkshopStep::OpenInCad {
                    content: content(bytes),
                },
                None,
            ),
            Action::ExportFromCad { path, bytes, old } => (
                path,
                WorkshopStep::ExportFromCad {
                    content: content(bytes),
                    replaces: old.as_ref().map(|old| old.size),
                },
                old.as_ref(),
            ),
        };
        let path = path.to_string();
        let shown = WorkshopCall {
            digest: digest(&[
                folder,
                &path,
                &format!("{step:?}"),
                // Which file it was exactly, not only its size.
                &format!("{old:?}"),
            ]),
            project: folder.to_owned(),
            path,
            step,
        };
        shown.validate().map_err(|e| e.message)?;
        Ok(Self { action, shown })
    }

    /// What the user is shown.
    #[must_use]
    pub const fn shown(&self) -> &WorkshopCall {
        &self.shown
    }

    /// The action, if `approved` is the approval of exactly this call.
    #[must_use]
    pub fn approved_by(self, approved: &WorkshopCall) -> Option<Action> {
        (*approved == self.shown).then_some(self.action)
    }
}

fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        // Lengths first, so that parts cannot run into each other.
        hash.update(size(part.as_bytes()).to_le_bytes());
        hash.update(part);
    }
    hex(&hash.finalize())
}

/// The user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Yes, to this.
    Approved(WorkshopCall),
    /// No, or no answer in time.
    NotApproved,
    /// The user was not asked, for this reason, a sentence for the model.
    NotAsked(String),
}

/// Puts cards in front of the user. See the [module docs](self) for what it has to hold to.
pub trait Approver {
    /// Whether it can ask at all, so that no work is done for a card nobody can see.
    fn available(&self) -> bool;

    /// Shows `call` and waits for the decision.
    fn ask(&mut self, call: &WorkshopCall) -> impl Future<Output = Decision> + Send;
}

/// Cards in the chat panel, for the question it is showing.
#[derive(Debug, Clone)]
pub struct Cards {
    /// The supervisor's socket.
    pub socket: PathBuf,
    /// The panel's token for the question.
    pub question: String,
}

impl Approver for Cards {
    fn available(&self) -> bool {
        true
    }

    async fn ask(&mut self, call: &WorkshopCall) -> Decision {
        let asked =
            trellis_client::actions::ask_user(&self.socket, self.question.clone(), call.clone());
        match asked.await {
            Ok(Some(approved)) => Decision::Approved(approved),
            Ok(None) => Decision::NotApproved,
            // The supervisor's own sentence can tell an offer that ran out from one declined.
            Err(error) if error.code == ActionErrorCode::RateLimited => {
                Decision::NotAsked(NO_MORE.to_owned())
            }
            Err(error) if error.code == ActionErrorCode::Unsupported => {
                Decision::NotAsked(NOT_AVAILABLE.to_owned())
            }
            Err(error) => Decision::NotAsked(error.message),
        }
    }
}

/// Refuses everything: there is nobody to ask.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCards;

impl Approver for NoCards {
    fn available(&self) -> bool {
        false
    }

    fn ask(&mut self, _call: &WorkshopCall) -> impl Future<Output = Decision> + Send {
        std::future::ready(Decision::NotAsked(NOT_AVAILABLE.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn open(path: &str, bytes: &[u8]) -> Result<Action, crate::confined::FolderError> {
        Ok(Action::OpenInCad {
            path: RelPath::parse(path)?,
            bytes: bytes.to_vec(),
        })
    }

    #[test]
    fn an_approval_is_good_for_one_exact_call() -> TestResult {
        let call = ProposedCall::new("/p", open("a.sc", b"one")?)?;
        let export = Action::ExportFromCad {
            path: RelPath::parse("a.sc")?,
            bytes: b"one".to_vec(),
            old: None,
        };
        for other in [
            ProposedCall::new("/p", open("a.sc", b"two")?)?,
            ProposedCall::new("/p", open("b.sc", b"one")?)?,
            ProposedCall::new("/q", open("a.sc", b"one")?)?,
            ProposedCall::new("/p", export)?,
        ] {
            assert_eq!(call.clone().approved_by(other.shown()), None);
        }
        let shown = call.shown().clone();
        assert_eq!(call.approved_by(&shown), Some(open("a.sc", b"one")?));
        Ok(())
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_another_call() -> TestResult {
        let delete = |inode| -> Result<_, Box<dyn std::error::Error>> {
            let path = RelPath::parse("a")?;
            let old = FileId::numbered(inode);
            Ok(ProposedCall::new("/p", Action::Delete { path, old })?)
        };
        let (one, two) = (delete(1)?, delete(2)?);
        assert_eq!(one.shown().step, two.shown().step);
        assert_eq!(one.approved_by(two.shown()), None);
        Ok(())
    }

    #[test]
    fn a_name_that_cannot_be_shown_exactly_gets_no_card() -> TestResult {
        for name in ["geh\u{e4}use.sc", "a\u{202e}cs.sc", &"a".repeat(201)] {
            assert!(ProposedCall::new("/p", open(name, b"")?).is_err(), "{name}");
        }
        assert!(ProposedCall::new("/pr\u{f6}jekt", open("a", b"")?).is_err());
        let call = ProposedCall::new("/p", open("dir/a b.sc", b"x")?)?;
        assert_eq!(call.shown().path, "dir/a b.sc");
        assert_eq!(call.shown().project, "/p");
        Ok(())
    }
}
