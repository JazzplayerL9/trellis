//! What a workshop chat wants to do to the user's files, and a person decides about.
//!
//! A workshop chat (`trellis-workbench`) works in one project folder. Overwriting or deleting a
//! file there, and giving one to `SolidCraft` or taking one out of it, each needs the user's yes.
//! `trellis-workbench-mcp` asks with [`crate::IpcRequest::AskUser`] and waits; the card is the
//! one every proposal gets ([`crate::confirm`]).
//!
//! # Who does it
//! Not the supervisor: it only passes the decision back. The server that asked keeps the call
//! with its content and carries it out itself, and only if what came back approved is equal to
//! what it asked about. [`WorkshopCall::digest`] covers everything the call does, also what is
//! not on the card, so an approval fits one call.
//!
//! # What is not on the card
//! The content of a file. The card has its size and the start of its SHA-256, which tell two
//! versions apart but do not say what is in them; for a file that is overwritten the card says
//! so.
//!
//! # Research
//! See `docs/research/workshop-chats.md`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::confirm::CardText;
use crate::terminal_command::MAX_SPACE_RUN;

/// Longest path or folder name shown, in bytes; as long as the panel can always show in full.
pub const MAX_NAME_BYTES: usize = 200;

/// Characters of a content's SHA-256 on the card.
const SHOWN_HASH_CHARS: usize = 12;

/// What a file would contain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileContent {
    /// Its size.
    pub bytes: u64,
    /// Its SHA-256, in lowercase hexadecimal.
    pub sha256: String,
}

/// What would be done to the file. Sizes are in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkshopStep {
    /// Replace it.
    Overwrite {
        /// Its new content.
        content: FileContent,
        /// The size it has now.
        replaces: u64,
    },
    /// Delete it.
    Delete {
        /// Its size.
        size: u64,
    },
    /// Give the AI's `SolidCraft` a copy.
    OpenInCad {
        /// What is in it.
        content: FileContent,
    },
    /// Write what `SolidCraft` exported to it.
    ExportFromCad {
        /// What was exported.
        content: FileContent,
        /// The size of the file it replaces, if there is one.
        replaces: Option<u64>,
    },
}

/// One step on one file of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkshopCall {
    /// Absolute path of the project folder.
    pub project: String,
    /// The file, relative to it.
    pub path: String,
    /// What would be done.
    pub step: WorkshopStep,
    /// SHA-256 over all of the call, in lowercase hexadecimal.
    pub digest: String,
}

/// Whether `text` is seen as what it is: one short line of printable ASCII, without spaces at
/// its ends or a gap in it.
fn is_exact(text: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&text.len())
        && text.bytes().all(|b| matches!(b, b' '..=b'~'))
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && !text.contains(&" ".repeat(MAX_SPACE_RUN + 1))
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl FileContent {
    fn describe(&self) -> String {
        let hash: String = self.sha256.chars().take(SHOWN_HASH_CHARS).collect();
        format!("{} bytes, SHA-256 {hash}", self.bytes)
    }
}

impl WorkshopCall {
    const fn content(&self) -> Option<&FileContent> {
        match &self.step {
            WorkshopStep::Delete { .. } => None,
            WorkshopStep::Overwrite { content, .. }
            | WorkshopStep::OpenInCad { content }
            | WorkshopStep::ExportFromCad { content, .. } => Some(content),
        }
    }

    /// Checks that it can be shown as exactly what it is.
    ///
    /// # Errors
    /// [`ActionErrorCode::Invalid`] with a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let refuse = |why: &str| Err(ActionError::new(ActionErrorCode::Invalid, why));
        if !is_exact(&self.path) || !is_exact(&self.project) {
            return refuse(
                "This needs the user's approval, and the card can only show names of up to 200 \
                 plain letters, digits and signs (ASCII) without gaps, so it was refused. Use \
                 another name, or ask the user to do it.",
            );
        }
        let inside = self
            .path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."));
        if !inside || !self.project.starts_with('/') {
            return refuse("The path must be inside the project folder, relative to it.");
        }
        let hashes = self.content().map(|content| content.sha256.as_str());
        if !hashes.into_iter().chain([&*self.digest]).all(is_sha256) {
            return refuse("A checksum is missing.");
        }
        Ok(())
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let size = |bytes: u64| format!("{bytes} bytes");
        let (title, approve, mut facts, warnings) = match &self.step {
            WorkshopStep::Overwrite { content, replaces } => (
                "Overwrite this file?",
                "Overwrite",
                vec![
                    ("New content", content.describe()),
                    ("Replaces", size(*replaces)),
                ],
                vec!["What the file has now is lost, and the new content is not shown here."],
            ),
            WorkshopStep::Delete { size: bytes } => (
                "Delete this file?",
                "Delete",
                vec![("Its size", size(*bytes))],
                vec!["It does not go to the trash."],
            ),
            WorkshopStep::OpenInCad { content } => (
                "Open this file in the AI's SolidCraft?",
                "Open",
                vec![("Content", content.describe())],
                Vec::new(),
            ),
            WorkshopStep::ExportFromCad {
                content,
                replaces: None,
            } => (
                "Export the design to this new file?",
                "Export",
                vec![("Content", content.describe())],
                Vec::new(),
            ),
            WorkshopStep::ExportFromCad {
                content,
                replaces: Some(old),
            } => (
                "Export the design over this file?",
                "Export",
                vec![("Content", content.describe()), ("Replaces", size(*old))],
                vec!["What the file has now is lost."],
            ),
        };
        facts.push(("In the project folder", self.project.clone()));
        CardText {
            title,
            details: self.path.clone(),
            facts,
            warnings,
            approve,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content() -> FileContent {
        FileContent {
            bytes: 5,
            sha256: "ab".repeat(32),
        }
    }

    fn call(path: &str, step: WorkshopStep) -> WorkshopCall {
        WorkshopCall {
            project: "/home/me/lamp".to_owned(),
            path: path.to_owned(),
            step,
            digest: "0".repeat(64),
        }
    }

    #[test]
    fn a_card_names_the_step_the_file_and_the_folder() {
        let steps = [
            (
                WorkshopStep::Overwrite {
                    content: content(),
                    replaces: 7,
                },
                "Overwrite this file?",
                true,
            ),
            (WorkshopStep::Delete { size: 7 }, "Delete this file?", true),
            (
                WorkshopStep::OpenInCad { content: content() },
                "Open this file in the AI's SolidCraft?",
                false,
            ),
            (
                WorkshopStep::ExportFromCad {
                    content: content(),
                    replaces: None,
                },
                "Export the design to this new file?",
                false,
            ),
            (
                WorkshopStep::ExportFromCad {
                    content: content(),
                    replaces: Some(7),
                },
                "Export the design over this file?",
                true,
            ),
        ];
        for (step, title, loses) in steps {
            let call = call("out/a b.sc", step);
            assert_eq!(call.validate(), Ok(()));
            let card = call.card_text();
            assert_eq!(card.title, title);
            assert_eq!(card.details, "out/a b.sc");
            assert_eq!(!card.warnings.is_empty(), loses, "{title}");
            assert_eq!(
                card.facts.iter().any(|(_, fact)| fact == "7 bytes"),
                loses,
                "{title}"
            );
            let folder = ("In the project folder", "/home/me/lamp".to_owned());
            assert_eq!(card.facts.last(), Some(&folder));
            assert!(card.is_plain());
        }
    }

    #[test]
    fn what_cannot_be_shown_exactly_is_refused() {
        let bad = |call: &WorkshopCall| {
            call.validate().map_err(|e| e.code) == Err(ActionErrorCode::Invalid)
        };
        let longest = "a".repeat(MAX_NAME_BYTES);
        let delete = || WorkshopStep::Delete { size: 1 };
        assert_eq!(call(&longest, delete()).validate(), Ok(()));
        for path in [
            "",
            " a",
            "a ",
            "a     b",
            "a\nb",
            "geh\u{e4}use.sc",
            "a\u{202e}cs.sc",
            "/etc/passwd",
            "../a",
            "a/../../b",
            "./a",
            "a//b",
            &format!("{longest}a"),
        ] {
            assert!(bad(&call(path, delete())), "{path:?}");
        }
        for project in ["", "lamp", "/pr\u{f6}jekt", &format!("/{longest}")] {
            let call = WorkshopCall {
                project: project.to_owned(),
                ..call("a", delete())
            };
            assert!(bad(&call), "{project:?}");
        }
        for hash in ["", "0", &"A".repeat(64), &"g".repeat(64)] {
            let digest = WorkshopCall {
                digest: hash.to_owned(),
                ..call("a", delete())
            };
            let sha256 = hash.to_owned();
            let content = FileContent { bytes: 1, sha256 };
            let inside = call("a", WorkshopStep::OpenInCad { content });
            assert!(bad(&digest) && bad(&inside), "{hash:?}");
        }
    }
}
