//! Something the AI proposes and a person decides about, once, in the chat panel.
//!
//! # The path of one proposal
//! ```text
//! model ─MCP→ trellis-desktop-mcp ─ProposeCommand→ trellis-supervisor ─Offer→ chat panel
//!                                                                              │ yes / no
//!       whoever carries it out ←───────────────── trellis-supervisor ←─Answer──┘
//! ```
//! An [`Offer`] says what kind of thing it is and exactly what ([`Proposal`]), where it came
//! from ([`Origin`]) and how long it is good for. The supervisor (`trellis-supervisor`'s
//! `confirm`) holds it; the answer repeats the [`Proposal`] that was shown, and only if it is
//! the same does anything happen. Nothing in an offer is an explanation by the model: what a
//! card says about it is Trellis's own text.
//!
//! A step of a workshop chat ([`WorkshopCall`]) comes from `trellis-workbench-mcp` instead,
//! with [`AskUser`](crate::IpcRequest::AskUser): it waits for the decision, and carries the
//! step out itself.
//!
//! # More kinds, more origins
//! Kinds so far: a terminal command, a document to open ([`crate::documents`]), a workshop
//! step and what the AI is told about the machine ([`crate::system_report`]). Another is a [`Proposal`] variant: its exact content, its check in
//! [`Proposal::validate`], its [`CardText`], its log line and what carries it out. The panel
//! draws every kind from its [`CardText`] alone. The matches on it have no catch-all, so the
//! compiler asks for each.
//! An offer that does not belong to a question on screen (from a background job, say) needs an
//! [`Origin`] of its own and a list of its own: the panel shows nothing next to a question
//! that is not from that question. A peer that does not know a kind or an origin cannot decode
//! the offer, so it never shows it as something else.
//!
//! # Research
//! - **`polkit`** (`pkexec`): the authentication dialog shows the exact program, and the
//!   decision goes from the user's agent to the authority, not through the program that asks.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode, ActionGroup};
use crate::documents::DocumentOffer;
use crate::end_program::EndOffer;
use crate::scene_plan::{SavePlan, SceneOffer};
use crate::system_report::SystemReport;
use crate::terminal_command::{CommandWarning, TerminalCommand, warnings};
use crate::workshop_call::WorkshopCall;

/// How long a proposal can be approved. Long enough to finish a thought: the panel may be closed
/// when it comes, and then only a mark in the bar and a short sentence tell of it.
pub const OFFER_LIFETIME: Duration = Duration::from_mins(5);

/// Length of a question token: 128 bits in hexadecimal.
pub const QUESTION_TOKEN_CHARS: usize = 32;

/// Passes the panel's question token to the `trellis-ai` it starts.
pub const QUESTION_ENV: &str = "TRELLIS_QUESTION";

/// Whether `token` has the form of a question token.
#[must_use]
pub fn is_question_token(token: &str) -> bool {
    token.len() == QUESTION_TOKEN_CHARS
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A new question token.
///
/// # Errors
/// An I/O error if the system has no random numbers.
pub fn random_question_token() -> std::io::Result<String> {
    use std::fmt::Write as _;
    use std::io::Read as _;
    let mut bytes = [0_u8; QUESTION_TOKEN_CHARS / 2];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().fold(String::new(), |mut token, byte| {
        let _ = write!(token, "{byte:02x}");
        token
    }))
}

/// What would happen if the user agrees: the kind and the exact content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "content", rename_all = "snake_case")]
pub enum Proposal {
    /// Run this command in a new terminal.
    TerminalCommand(TerminalCommand),
    /// Let a workshop chat do this to a file of its project.
    WorkshopCall(WorkshopCall),
    /// Open this document, and perhaps later ones without asking.
    OpenDocument(DocumentOffer),
    /// Tell the AI exactly this about the machine.
    SystemReport(SystemReport),
    /// Start this scene, and perhaps later again without asking.
    StartScene(SceneOffer),
    /// Save this as a scene.
    SaveScene(SavePlan),
    /// End this one process.
    EndProgram(EndOffer),
}

impl Proposal {
    /// Checks that it can be shown as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        match self {
            Self::TerminalCommand(what) => what.validate(),
            Self::OpenDocument(offer) => offer.validate(),
            Self::SystemReport(report) => report.validate(),
            Self::StartScene(offer) => offer.plan.validate(),
            Self::SaveScene(plan) => plan.validate(),
            Self::EndProgram(offer) => offer.validate(),
            Self::WorkshopCall(what) => what.validate(),
        }
    }

    /// The same, as it is written to the log: without lines of the user's files, or what a
    /// report says.
    #[must_use]
    pub fn for_log(&self) -> Self {
        match self {
            Self::TerminalCommand(_)
            | Self::OpenDocument(_)
            | Self::StartScene(_)
            | Self::SaveScene(_)
            | Self::EndProgram(_) => self.clone(),
            Self::WorkshopCall(what) => Self::WorkshopCall(what.for_log()),
            Self::SystemReport(report) => Self::SystemReport(report.for_log()),
        }
    }

    /// The group of actions the user has to allow for the AI to propose it. `None` for a step
    /// of a workshop chat: those groups are about the desktop, and the user started that chat.
    #[must_use]
    pub const fn group(&self) -> Option<ActionGroup> {
        match self {
            Self::TerminalCommand(_) => Some(ActionGroup::Terminal),
            Self::OpenDocument(_) => Some(ActionGroup::Open),
            Self::SystemReport(_) | Self::EndProgram(_) => Some(ActionGroup::System),
            Self::StartScene(_) | Self::SaveScene(_) => Some(ActionGroup::Launch),
            Self::WorkshopCall(_) => None,
        }
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        match self {
            Self::TerminalCommand(what) => CardText {
                title: "Run this command?",
                details: what.command.clone(),
                facts: vec![("In a new terminal, in the folder", what.dir.clone())],
                warnings: warnings(&what.command)
                    .into_iter()
                    .map(CommandWarning::describe)
                    .collect(),
                excerpt: Vec::new(),
                approve: "Run",
                // Never for a command: it could do anything.
                chat: None,
            },
            Self::WorkshopCall(what) => what.card_text(),
            Self::OpenDocument(offer) => offer.card_text(),
            Self::SystemReport(report) => report.card_text(),
            Self::StartScene(offer) => offer.card_text(),
            Self::SaveScene(plan) => plan.card_text(),
            Self::EndProgram(offer) => offer.card_text(),
        }
    }
}

/// What the card for a [`Proposal`] says, the same for every kind. Approving is good for this
/// one time only, unless the card says otherwise.
///
/// The `&'static str` parts are Trellis's own words. Whatever the model, a server or a file
/// had a say in belongs in [`Self::details`] or [`Self::facts`], which are drawn character by
/// character as data; it must never be put into a title or a warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardText {
    /// The question the user answers.
    pub title: &'static str,
    /// Exactly what would happen, shown apart from everything else.
    pub details: String,
    /// More that matters for the decision: what it is, and its exact text. Without the first it
    /// belongs to the fact before it.
    pub facts: Vec<(&'static str, String)>,
    /// What to point out. These inform; they are not a security boundary.
    pub warnings: Vec<&'static str>,
    /// Lines from a file, for the decision. The card draws them in a box of their own, each
    /// behind its mark, and says that the text is not Trellis's.
    pub excerpt: Vec<ExcerptLine>,
    /// The word on the button that approves.
    pub approve: &'static str,
    /// The word on a second button, which approves the same again during this chat, if that is
    /// possible. What "the same" is, is one of [`Self::facts`].
    pub chat: Option<&'static str>,
}

/// A line of somebody else's text on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcerptLine {
    /// Whether it would be added (`+`) or removed (`-`).
    pub added: bool,
    /// The line. May be empty.
    pub text: String,
}

impl CardText {
    /// Whether the details, facts and excerpt are lines of printable ASCII, so that what is
    /// seen is what is there. Others get no card, whatever [`Proposal::validate`] says.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        std::iter::once(&self.details)
            .chain(self.facts.iter().map(|(_, text)| text))
            .all(|text| !text.is_empty() && is_printable(text))
            && self.excerpt.iter().all(|line| is_printable(&line.text))
    }
}

/// What the user decided about a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Nothing happens.
    No,
    /// Yes, to exactly this, or to what the card says beyond it.
    Yes,
    /// Yes, and to the same again during this chat, as far as the card says
    /// ([`CardText::chat`]). Not possible for most.
    ForChat,
}

fn is_printable(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b' '..=b'~'))
}

/// Where a proposal comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The answer to the question with this token.
    Question(String),
}

/// A proposal waiting for the user's decision, as the panel gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Offer {
    /// Random, and good for one answer.
    pub id: u64,
    /// What would happen.
    pub what: Proposal,
    /// Where it comes from.
    pub origin: Origin,
    /// How long it can still be approved, in milliseconds.
    pub expires_in_ms: u64,
}

/// What became of a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmEvent {
    /// Shown to the user.
    Proposed,
    /// The user agreed. Logged with the content, as the next one is and no other.
    Approved,
    /// The user agreed, for the rest of the chat.
    ApprovedForChat,
    /// The user said no.
    Cancelled,
    /// Nobody decided in time.
    Expired,
    /// Dropped with its question: a new one, a closed panel, lock or blackout.
    Withdrawn,
    /// Never shown, or not what was shown, for this reason.
    Refused(ActionErrorCode),
    /// Approved, but it could not be carried out, for this reason.
    Failed(ActionErrorCode),
}

/// One line of the log of decisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmLogEntry {
    /// When.
    pub time: chrono::DateTime<chrono::Utc>,
    /// What happened.
    pub confirm_event: ConfirmEvent,
    /// What was approved, for [`ConfirmEvent::Approved`] and
    /// [`ConfirmEvent::ApprovedForChat`] only: a person has read that one. The
    /// content of any other was chosen by the model alone and is never written down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Proposal>,
}

/// What the user approved and what failed after that, in
/// [`crate::ai_actions::ACTION_LOG_DIR`].
pub const APPROVAL_LOG_FILE: &str = "approvals.jsonl";

/// The previous [`APPROVAL_LOG_FILE`].
pub const APPROVAL_LOG_OLD_FILE: &str = "approvals.old.jsonl";

/// What was proposed, and what never happened. Kept apart so that proposals cannot push out
/// what the user approved.
pub const PROPOSAL_LOG_FILE: &str = "proposals.jsonl";

/// The previous [`PROPOSAL_LOG_FILE`].
pub const PROPOSAL_LOG_OLD_FILE: &str = "proposals.old.jsonl";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_token_is_128_bits_of_hex() -> std::io::Result<()> {
        let token = random_question_token()?;
        assert!(is_question_token(&token), "{token}");
        assert_ne!(random_question_token()?, token);
        assert!(is_question_token("0123456789abcdef0123456789abcdef"));
        for bad in [
            "",
            "0123456789abcdef0123456789abcde",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcde ",
            "--allow-actions=terminal--------",
        ] {
            assert!(!is_question_token(bad), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn an_offer_of_an_unknown_kind_or_origin_is_not_read() -> Result<(), serde_json::Error> {
        let offer = Offer {
            id: 1,
            what: Proposal::TerminalCommand(TerminalCommand {
                command: "ls".to_owned(),
                dir: "/".to_owned(),
            }),
            origin: Origin::Question("t".to_owned()),
            expires_in_ms: 5,
        };
        let line = serde_json::to_string(&offer)?;
        assert_eq!(serde_json::from_str::<Offer>(&line)?, offer);
        for (known, other) in [("terminal_command", "web_request"), ("question", "job")] {
            assert!(line.contains(known), "{line}");
            let line = line.replace(known, other);
            assert!(serde_json::from_str::<Offer>(&line).is_err(), "{line}");
        }
        Ok(())
    }

    #[test]
    fn a_proposal_is_as_strict_as_what_it_holds() {
        let run = |command: &str, dir: &str| {
            Proposal::TerminalCommand(TerminalCommand {
                command: command.to_owned(),
                dir: dir.to_owned(),
            })
            .validate()
        };
        assert_eq!(run("ls", "/"), Ok(()));
        for (command, dir) in [("", "/"), ("ls\nrm x", "/"), ("ls", "not/absolute")] {
            assert!(run(command, dir).is_err(), "{command:?} in {dir:?}");
        }
    }

    #[test]
    fn a_card_says_exactly_what_would_happen() {
        let text = Proposal::TerminalCommand(TerminalCommand {
            command: "sudo ls".to_owned(),
            dir: "/home/me".to_owned(),
        })
        .card_text();
        assert_eq!(text.details, "sudo ls");
        assert!(text.facts.iter().any(|(_, fact)| fact == "/home/me"));
        assert_eq!(text.warnings, [CommandWarning::Administrator.describe()]);
        assert!(text.is_plain());
        for bad in ["", "a\nb", "\u{202e}x", "\u{e9}"] {
            let details = CardText {
                details: bad.to_owned(),
                ..text.clone()
            };
            let fact = CardText {
                facts: vec![("In", "/".to_owned()), ("On", bad.to_owned())],
                ..text.clone()
            };
            assert!(!details.is_plain() && !fact.is_plain(), "{bad:?}");
            let excerpt = CardText {
                excerpt: vec![ExcerptLine {
                    added: true,
                    text: bad.to_owned(),
                }],
                ..text.clone()
            };
            assert_eq!(excerpt.is_plain(), bad.is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn only_what_was_approved_is_in_its_log_line() -> Result<(), serde_json::Error> {
        let entry = ConfirmLogEntry {
            time: chrono::DateTime::UNIX_EPOCH,
            confirm_event: ConfirmEvent::Refused(ActionErrorCode::Invalid),
            approved: None,
        };
        let line = serde_json::to_string(&entry)?;
        assert_eq!(
            line,
            r#"{"time":"1970-01-01T00:00:00Z","confirm_event":{"refused":"invalid"}}"#
        );
        assert_eq!(serde_json::from_str::<ConfirmLogEntry>(&line)?, entry);
        Ok(())
    }
}
