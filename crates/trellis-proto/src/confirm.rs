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
//! # More kinds, more origins
//! A terminal command is the only kind so far. Another is a [`Proposal`] variant: its exact
//! content, its check in [`Proposal::validate`], its text on the card, its log line and
//! what carries it out. The matches on it have no catch-all, so the compiler asks for each.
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

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::terminal_command::TerminalCommand;

/// How long a proposal can be approved.
pub const OFFER_LIFETIME: Duration = Duration::from_mins(1);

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
}

impl Proposal {
    /// Checks that it can be shown as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        match self {
            Self::TerminalCommand(what) => what.validate(),
        }
    }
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
    /// The user agreed. The only event logged with the content.
    Approved,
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
    /// What was approved, for [`ConfirmEvent::Approved`] only: a person has read that one. The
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
