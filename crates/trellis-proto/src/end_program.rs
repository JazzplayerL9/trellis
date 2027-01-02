//! Ending a program that hangs, each time only after the user said yes to exactly that.
//!
//! ```text
//! model ─end_program(number, name)→ trellis-desktop-mcp ─EndProgram→ trellis-supervisor: finds
//!   the process and holds it, shows a card ─yes→ asks it to end, waits ─still there→ a second
//!   card ─yes→ forces it
//! ```
//!
//! The model names one process by its number and its name, as it got them from a
//! [`crate::system_report`] that the user read and agreed to in the same conversation. Any other
//! is refused, so that it cannot find out what runs by trying. All else on the card is what the supervisor found
//! out itself. There is no "for this chat" here, and no answer by voice.
//!
//! # Research (Rule #0)
//! GNOME System Monitor asks "End …?" and, as another thing to choose, "Force Stop …?", and warns
//! of lost data; KDE's System Monitor offers both, too. Here the second is offered only after the
//! first did not help.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::confirm::CardText;

/// Longest text of a fact, in bytes.
pub const MAX_FACT_BYTES: usize = 160;

/// The end of one process, as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EndOffer {
    /// Its number.
    pub process: u32,
    /// When it started, in ticks since the machine did: a number alone is used again.
    pub started: u64,
    /// The name it has given itself, as far as it is letters, digits and `._+-`.
    pub name: String,
    /// The file it runs. `None` if that cannot be shown exactly.
    pub file: Option<String>,
    /// How long it has been running, to read.
    pub age: String,
    /// How much memory it holds alone, to read.
    pub memory: String,
    /// How many processes have this name, itself counted.
    pub alike: u32,
    /// The name of the process it belongs to, if that says something.
    pub parent: Option<String>,
    /// It was asked and is still there: now it is ended without being asked.
    pub force: bool,
    /// The conversation has read from the web.
    pub after_web: bool,
}

impl EndOffer {
    /// Checks that the card can show it as exactly what it is.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let fits = |text: &String| {
            (1..=MAX_FACT_BYTES).contains(&text.len())
                && text.bytes().all(|b| matches!(b, b' '..=b'~'))
                && text.trim() == text
        };
        let texts = [&self.name, &self.age, &self.memory];
        let more = self.file.iter().chain(&self.parent);
        if texts.into_iter().chain(more).all(fits) {
            return Ok(());
        }
        Err(ActionError::new(
            ActionErrorCode::Failed,
            "What would end cannot be shown exactly. Tell the user.",
        ))
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let alike = match self.alike {
            0 | 1 => String::new(),
            more => format!("one of {more} with this name, "),
        };
        let which = format!("{}, {alike}running for {}", self.process, self.age);
        let mut facts = vec![
            ("Process", which),
            ("Its memory, free afterwards", self.memory.clone()),
        ];
        facts.extend(self.file.clone().map(|file| ("It runs", file)));
        facts.extend(self.parent.clone().map(|parent| ("Its parent", parent)));
        let mut warnings = vec![if self.force {
            "It was asked to end and is still there. By force it cannot save anything: what it has \
             not saved is lost."
        } else {
            "It stops what it is doing. Work in it that is not saved may be lost."
        }];
        if self.after_web {
            warnings.push(
                "The AI has read web pages or a log in this conversation. Was it you who wanted this?",
            );
        }
        CardText {
            title: if self.force {
                "End this program by force?"
            } else {
                "End this program?"
            },
            details: self.name.clone(),
            facts,
            warnings,
            excerpt: Vec::new(),
            approve: if self.force { "Force" } else { "End it" },
            // Never: the next one is another program.
            chat: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> EndOffer {
        EndOffer {
            process: 4711,
            started: 99,
            name: "rustc".to_owned(),
            file: Some("/usr/bin/rustc".to_owned()),
            age: "2 hours".to_owned(),
            memory: "9.0 GB".to_owned(),
            alike: 1,
            parent: None,
            force: false,
            after_web: false,
        }
    }

    #[test]
    fn the_card_says_which_and_is_good_for_once() {
        let card = offer().card_text();
        assert_eq!(card.details, "rustc");
        assert!(
            card.facts
                .iter()
                .any(|(_, fact)| fact.starts_with("4711, "))
        );
        assert_eq!(card.chat, None);
        let forced = EndOffer {
            force: true,
            ..offer()
        };
        assert_ne!(forced.card_text().title, card.title);
        assert_ne!(forced.card_text().approve, card.approve);
    }

    #[test]
    fn what_cannot_be_shown_exactly_is_refused() {
        assert_eq!(offer().validate(), Ok(()));
        for name in ["", "b\u{e4}d", "two\nlines", " space"] {
            let bad = EndOffer {
                name: name.to_owned(),
                ..offer()
            };
            assert!(bad.validate().is_err(), "{name:?}");
        }
        let long = EndOffer {
            file: Some("x".repeat(MAX_FACT_BYTES + 1)),
            ..offer()
        };
        assert!(long.validate().is_err());
    }
}
