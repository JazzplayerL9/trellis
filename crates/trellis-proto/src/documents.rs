//! A document the AI asks to open, between the supervisor, the compositor and the user.
//!
//! The compositor alone can say what a path really leads to and what would open it
//! (`trellis-comp`'s `open_document`); the supervisor knows what the user agreed to. So there are
//! two steps ([`DocumentStep`]): *inspect* describes the [`Document`], and *open* opens exactly
//! that one. The compositor then makes every check again and compares the result, the file's
//! identity included, with what it is told to open: a card may have waited in between, and the
//! file may have changed.
//!
//! # When the user is asked
//! * Before the first document of all: a yes is remembered, for plain documents in the trusted
//!   folders ([`DocumentOffer::standing`]). After a no, or none in time, each card is for one
//!   document only, until the supervisor starts anew.
//! * Before every document an application may run part of ([`DocumentRisk`]), each time.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::confirm::CardText;
use crate::desktop_apps::is_app_id;
use crate::terminal_command::MAX_SPACE_RUN;

/// Longest path shown on a card, in bytes.
pub const MAX_CARD_PATH_BYTES: usize = 300;

/// What an application might do with a document besides showing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentRisk {
    /// Nothing known.
    None,
    /// A table with cells that a spreadsheet may calculate.
    Formulas,
    /// A text that may load pictures from the internet when shown.
    RemotePictures,
    /// An office file. None that is known to have macros gets this far.
    Office,
    /// An office file in an old binary format, in which macros cannot be ruled out.
    OldOffice,
}

/// A document as the compositor found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    /// Its absolute path, without symbolic links.
    pub path: String,
    /// Desktop-file id of the application that would open it.
    pub app: String,
    /// That application's `Name=`.
    pub app_name: String,
    /// What to warn about.
    pub risk: DocumentRisk,
    /// Changes with the file. Compared only, never shown.
    pub stamp: String,
}

fn is_plain(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| matches!(b, b' '..=b'~'))
}

impl Document {
    /// The file's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Checks that a card can show it as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let shown = is_plain(&self.path)
            && self.path.starts_with('/')
            && self.path.len() <= MAX_CARD_PATH_BYTES
            && !self.path.contains(&" ".repeat(MAX_SPACE_RUN + 1));
        if shown && is_app_id(&self.app) && is_plain(&self.app) {
            return Ok(());
        }
        Err(ActionError::new(
            ActionErrorCode::Unsupported,
            "The user has to be asked before this document is opened, but its path or application \
             cannot be shown exactly: it is very long, or has accents or symbols. Tell them where \
             the document is instead.",
        ))
    }
}

/// A document to ask the user about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentOffer {
    /// The document.
    pub document: Document,
    /// A yes is also good for every later document without a [`DocumentRisk`].
    pub standing: bool,
}

const READS: &str = "The AI can read what it opens, and what it reads goes to its provider";

impl DocumentOffer {
    /// Checks that it can be shown, and that only a plain document asks for more than itself.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        if self.standing && self.document.risk != DocumentRisk::None {
            return Err(ActionError::new(
                ActionErrorCode::Invalid,
                "That document can only be opened once at a time.",
            ));
        }
        self.document.validate()
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let Document { app, app_name, .. } = &self.document;
        let app = if is_plain(app_name) {
            format!("{app_name} ({app})")
        } else {
            app.clone()
        };
        let mut warnings = vec![READS];
        if self.standing {
            warnings.push(
                "From now on it opens documents in Projects and TrellisWorkspace without asking",
            );
        }
        warnings.extend(match self.document.risk {
            DocumentRisk::None => None,
            DocumentRisk::Formulas => Some(
                "This table has formulas, which can load things from the internet or start \
                 programs",
            ),
            DocumentRisk::RemotePictures => Some(
                "This document may load pictures from the internet when shown, and their \
                 addresses can carry information out",
            ),
            DocumentRisk::Office => Some(
                "Office files can contain macros (small programs) and can load things from the \
                 internet",
            ),
            DocumentRisk::OldOffice => Some(
                "This old Office format can hide macros (small programs) where Trellis cannot \
                 check for them. Open it only if you know who made it",
            ),
        });
        CardText {
            title: if self.standing {
                "Let the AI open this document, and others later?"
            } else {
                "Open this document, this one time?"
            },
            details: self.document.path.clone(),
            facts: vec![("Opens in", app)],
            warnings,
            excerpt: Vec::new(),
            approve: if self.standing { "Allow" } else { "Open" },
        }
    }
}

/// What the compositor is asked to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentStep {
    /// Say what is at this path, as the AI gave it. Opens nothing.
    Inspect(String),
    /// Open this, if it is still exactly this.
    Open(Document),
}

/// A [`DocumentStep`] on its way to the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentRequest {
    /// Echoed in the answer, as for [`crate::ActionRequest`].
    pub id: u64,
    /// What to do.
    pub step: DocumentStep,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(path: &str, risk: DocumentRisk, standing: bool) -> DocumentOffer {
        DocumentOffer {
            document: Document {
                path: path.to_owned(),
                app: "writer".to_owned(),
                app_name: "Writer".to_owned(),
                risk,
                stamp: "1".to_owned(),
            },
            standing,
        }
    }

    #[test]
    fn a_card_says_what_a_yes_is_good_for() {
        let first = offer("/home/me/Projects/a.md", DocumentRisk::None, true).card_text();
        assert_eq!(first.details, "/home/me/Projects/a.md");
        assert_eq!(first.facts, [("Opens in", "Writer (writer)".to_owned())]);
        assert!(first.is_plain() && first.warnings.contains(&READS));
        assert!(first.warnings.iter().any(|w| w.contains("without asking")));
        for (risk, word) in [
            (DocumentRisk::Formulas, "formulas"),
            (DocumentRisk::RemotePictures, "pictures from the internet"),
            (DocumentRisk::Office, "macros"),
            (DocumentRisk::OldOffice, "old Office format"),
        ] {
            let card = offer("/a.xls", risk, false).card_text();
            assert!(card.warnings.contains(&READS));
            assert!(card.warnings.iter().any(|w| w.contains(word)), "{risk:?}");
            assert!(!card.warnings.iter().any(|w| w.contains("without asking")));
            assert_ne!(card.title, first.title);
            assert!(offer("/a.xls", risk, false).validate().is_ok());
            assert!(offer("/a.xls", risk, true).validate().is_err(), "{risk:?}");
        }
    }

    #[test]
    fn what_cannot_be_shown_exactly_is_not_asked_about() {
        let long = format!("/{}", "a".repeat(MAX_CARD_PATH_BYTES));
        for path in ["", "a.md", "/\u{e9}.md", "/a\n.md", "/a     .md", &long] {
            assert!(
                offer(path, DocumentRisk::None, true).validate().is_err(),
                "{path}"
            );
        }
        let mut odd = offer("/a.md", DocumentRisk::None, true);
        odd.document.app_name = "Schreibkr\u{e4}m".to_owned();
        assert_eq!(
            odd.card_text().facts,
            [("Opens in", "writer".to_owned())],
            "the id alone"
        );
        odd.document.app = "\u{e4}".to_owned();
        assert!(odd.validate().is_err());
    }
}
