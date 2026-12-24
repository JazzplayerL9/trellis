//! Asking the user about one call.
//!
//! A call that needs approval becomes a [`ProposedCall`]: what would be done, with the bytes it
//! would be done with, and the [`Card`] the user reads. An [`Approver`] sees only the card and
//! answers with the digest it was shown. The gateway then carries out the call it kept, never
//! anything sent again, and only if the digest is that call's.
//!
//! # Not connected yet
//! The cards themselves are being built for terminal commands (`trellis_proto::confirm`).
//! Until that is merged the only approver is [`NoCards`], so every call that needs approval is
//! refused. `docs/research/workshop-chats.md` lists what has to be connected.
//!
//! # What an approver must hold to
//! * Dropping the future of [`Approver::ask`] withdraws the card: the chat was stopped, the
//!   session locked, or the panel closed.
//! * Declined and expired are the same answer, [`Decision::NotApproved`]: the model gets no
//!   hint about why.
//! * One approval, one call. There is no way to approve anything in advance.

use sha2::{Digest as _, Sha256};

use crate::confined::{FileId, RelPath};
use crate::project::hex;

/// Longest path shown on a card, in characters.
const MAX_SHOWN: usize = 300;

/// What the model is told when the user did not approve, whatever the reason.
pub const NOT_APPROVED: &str = "The user did not approve this, so nothing was done. Do not try \
it again unless they ask for it.";

/// What the model is told while there are no cards.
pub const NOT_AVAILABLE: &str = "This needs the user's approval on a card, and this version of \
Trellis cannot show one for it yet, so nothing was done. Tell the user.";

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

/// What the user reads before deciding.
///
/// Titles, labels and the approve word are Trellis's own text. What the model or a file had a
/// say in is only in `details` and in the second half of `facts`, as one line of printable ASCII.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// The question.
    pub title: &'static str,
    /// Exactly what it is about.
    pub details: String,
    /// More that matters: a fixed label and its text.
    pub facts: Vec<(&'static str, String)>,
    /// The word on the button that approves.
    pub approve: &'static str,
    /// Names this call and no other.
    pub digest: CallDigest,
}

/// SHA-256 over the kind of call, its exact arguments and the content it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallDigest(pub [u8; 32]);

/// A call waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedCall {
    action: Action,
    card: Card,
}

fn content_fact(bytes: &[u8]) -> String {
    let digest = hex(&Sha256::digest(bytes));
    let short: String = digest.chars().take(12).collect();
    format!("{} bytes, SHA-256 {short}", bytes.len())
}

impl ProposedCall {
    /// Makes the card for `action` in the project folder `folder`.
    ///
    /// # Errors
    /// A sentence for the model if a name cannot be shown exactly as it is.
    pub fn new(folder: &str, action: Action) -> Result<Self, String> {
        let digest = digest(folder, &action);
        let (title, path, facts, approve) = match &action {
            Action::Overwrite { path, bytes, old } => (
                "Overwrite this file?",
                path,
                vec![
                    ("New content", content_fact(bytes)),
                    ("Replaces", format!("{} bytes", old.size)),
                ],
                "Overwrite",
            ),
            Action::Delete { path, old } => (
                "Delete this file?",
                path,
                vec![("Its size", format!("{} bytes", old.size))],
                "Delete",
            ),
            Action::OpenInCad { path, bytes } => (
                "Open this file in the AI's SolidCraft?",
                path,
                vec![("Content", content_fact(bytes))],
                "Open",
            ),
            Action::ExportFromCad { path, bytes, old } => (
                if old.is_some() {
                    "Export the design over this file?"
                } else {
                    "Export the design to this new file?"
                },
                path,
                std::iter::once(("Content", content_fact(bytes)))
                    .chain(old.map(|old| ("Replaces", format!("{} bytes", old.size))))
                    .collect(),
                "Export",
            ),
        };
        let mut facts = facts;
        facts.push(("In the project folder", folder.to_owned()));
        let details = path.to_string();
        if !is_plain(&details) || !is_plain(folder) {
            return Err(format!(
                "This needs the user's approval, and a card can only show names of up to \
                 {MAX_SHOWN} plain letters, digits and signs (ASCII), so it was refused. Use \
                 another name, or ask the user to do it."
            ));
        }
        Ok(Self {
            card: Card {
                title,
                details,
                facts,
                approve,
                digest,
            },
            action,
        })
    }

    /// What the user is shown.
    #[must_use]
    pub const fn card(&self) -> &Card {
        &self.card
    }

    /// The action, if `approved` is the approval of exactly this call.
    #[must_use]
    pub fn approved_by(self, approved: CallDigest) -> Option<Action> {
        (approved == self.card.digest).then_some(self.action)
    }
}

/// Whether `text` is seen as what it is: one line of printable ASCII, not too long.
fn is_plain(text: &str) -> bool {
    (1..=MAX_SHOWN).contains(&text.len()) && text.bytes().all(|b| matches!(b, b' '..=b'~'))
}

fn digest(folder: &str, action: &Action) -> CallDigest {
    let (kind, path, bytes, old) = match action {
        Action::Overwrite { path, bytes, old } => {
            ("overwrite", path, Some(bytes.as_slice()), Some(old))
        }
        Action::Delete { path, old } => ("delete", path, None, Some(old)),
        Action::OpenInCad { path, bytes } => ("open", path, Some(bytes.as_slice()), None),
        Action::ExportFromCad { path, bytes, old } => {
            ("export", path, Some(bytes.as_slice()), old.as_ref())
        }
    };
    let content = bytes.map(Sha256::digest);
    let mut hash = Sha256::new();
    for part in [
        kind.as_bytes(),
        folder.as_bytes(),
        path.to_string().as_bytes(),
        content.as_deref().unwrap_or_default(),
        format!("{old:?}").as_bytes(),
    ] {
        // Lengths first, so that parts cannot run into each other.
        hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        hash.update(part);
    }
    CallDigest(hash.finalize().into())
}

/// The user's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Yes, to the call with this digest.
    Approved(CallDigest),
    /// No, or no answer in time.
    NotApproved,
    /// There is no way to ask.
    Unavailable,
}

/// Puts cards in front of the user. See the [module docs](self) for what it has to hold to.
pub trait Approver {
    /// Whether it can ask at all, so that no work is done for a card nobody can see.
    fn available(&self) -> bool;

    /// Shows `card` and waits for the decision.
    fn ask(&mut self, card: &Card) -> impl Future<Output = Decision> + Send;
}

/// Refuses everything: there are no cards yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCards;

impl Approver for NoCards {
    fn available(&self) -> bool {
        false
    }

    fn ask(&mut self, _card: &Card) -> impl Future<Output = Decision> + Send {
        std::future::ready(Decision::Unavailable)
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
            assert_eq!(call.clone().approved_by(other.card().digest), None);
        }
        let digest = call.card().digest;
        assert_eq!(call.approved_by(digest), Some(open("a.sc", b"one")?));
        Ok(())
    }

    #[test]
    fn a_name_that_cannot_be_shown_exactly_gets_no_card() -> TestResult {
        for name in ["gehäuse.sc", "a\u{202e}cs.sc", &"a".repeat(301)] {
            assert!(ProposedCall::new("/p", open(name, b"")?).is_err(), "{name}");
        }
        assert!(ProposedCall::new("/pröjekt", open("a", b"")?).is_err());
        let card = ProposedCall::new("/p", open("dir/a b.sc", b"x")?)?;
        assert_eq!(card.card().details, "dir/a b.sc");
        assert_eq!(
            card.card().facts,
            [
                ("Content", "1 bytes, SHA-256 2d711642b726".to_owned()),
                ("In the project folder", "/p".to_owned())
            ]
        );
        Ok(())
    }
}
