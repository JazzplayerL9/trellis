//! What a workshop chat wants to do to the user's files, and a person decides about.
//!
//! A workshop chat (`trellis-workbench`) works in one project folder. Overwriting or deleting a
//! file there, creating one that other programs run by themselves, and giving one to `SolidCraft`
//! or taking one out of it, each needs the user's yes. So does working in a folder outside the
//! two trusted ones ([`crate::trusted_folders`]) at all.
//! And everything a 3D printer does ([`crate::printer_call`]) but stopping.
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
//! The whole content of a file. The card has its size and the start of its SHA-256, which tell
//! two versions apart but do not say what is in them. For a text file that is written it also has
//! the number of changed lines and the first few ([`crate::file_change`]), or says why not.
//!
//! # Research
//! See `docs/research/workshop-chats.md`.

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode};
use crate::confirm::{CardText, ExcerptLine};
use crate::file_change::FileChange;
use crate::printer_call::PrinterCall;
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

/// How many days a copy of an old version is kept. [`OldFile`]'s card names it.
pub const KEPT_DAYS: u64 = 30;

/// A file that would be lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OldFile {
    /// Its size in bytes.
    pub size: u64,
    /// The absolute path of the folder a copy of it is put in first, if one is kept.
    pub kept: Option<String>,
}

/// What would be done to the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkshopStep {
    /// Create it. Only asked about for a file other programs run by themselves.
    CreateRunnable {
        /// Its content.
        content: FileContent,
        /// Its first lines.
        change: FileChange,
    },
    /// Replace it.
    Overwrite {
        /// Its new content.
        content: FileContent,
        /// What it is now.
        replaces: OldFile,
        /// What would change.
        change: FileChange,
        /// Whether other programs run a file of this name by themselves.
        runnable: bool,
    },
    /// Delete it.
    Delete {
        /// What it is now.
        old: OldFile,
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
        /// The file it replaces, if there is one.
        replaces: Option<OldFile>,
    },
    /// Let the chat work in this folder at all. It has no file.
    UseFolder {
        /// Who else gets what is written there.
        synced: Option<Synced>,
    },
    /// Have a 3D printer do something. Only an upload has a file.
    Printer(PrinterCall),
}

/// Who else gets what is written to a folder, as far as its name and mount tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Synced {
    /// Google Drive.
    GoogleDrive,
    /// Another service, or another computer on the network.
    Elsewhere,
}

impl Synced {
    const fn describe(self) -> &'static str {
        match self {
            Self::GoogleDrive => {
                "This folder looks synced with Google Drive: what the AI writes or deletes here \
                 is written or deleted there too, and on your other devices."
            }
            Self::Elsewhere => {
                "This folder looks synced or shared with another service or computer: what the \
                 AI writes or deletes here is written or deleted there too."
            }
        }
    }
}

/// One step on one file of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkshopCall {
    /// Absolute path of the project folder.
    pub project: String,
    /// The file, relative to it. Empty for a step without one.
    pub path: String,
    /// What would be done.
    pub step: WorkshopStep,
    /// SHA-256 over all of the call, in lowercase hexadecimal.
    pub digest: String,
}

/// Whether `text` is seen as what it is: one short line of printable ASCII, without spaces at
/// its ends or a gap in it.
#[must_use]
pub fn is_exact(text: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&text.len())
        && text.bytes().all(|b| matches!(b, b' '..=b'~'))
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && !text.contains(&" ".repeat(MAX_SPACE_RUN + 1))
}

/// Whether the relative path `text` stays inside its folder.
pub(crate) fn is_inside(text: &str) -> bool {
    text.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl FileContent {
    pub(crate) fn describe(&self) -> String {
        let hash: String = self.sha256.chars().take(SHOWN_HASH_CHARS).collect();
        format!("{} bytes, SHA-256 {hash}", self.bytes)
    }
}

impl WorkshopCall {
    const fn content(&self) -> Option<&FileContent> {
        match &self.step {
            WorkshopStep::Delete { .. }
            | WorkshopStep::UseFolder { .. }
            | WorkshopStep::Printer(_) => None,
            WorkshopStep::CreateRunnable { content, .. }
            | WorkshopStep::Overwrite { content, .. }
            | WorkshopStep::OpenInCad { content }
            | WorkshopStep::ExportFromCad { content, .. } => Some(content),
        }
    }

    const fn change(&self) -> Option<&FileChange> {
        match &self.step {
            WorkshopStep::CreateRunnable { change, .. }
            | WorkshopStep::Overwrite { change, .. } => Some(change),
            _ => None,
        }
    }

    const fn old_file(&self) -> Option<&OldFile> {
        match &self.step {
            WorkshopStep::Overwrite { replaces, .. } => Some(replaces),
            WorkshopStep::ExportFromCad { replaces, .. } => replaces.as_ref(),
            WorkshopStep::Delete { old } => Some(old),
            _ => None,
        }
    }

    /// Checks that it can be shown as exactly what it is.
    ///
    /// # Errors
    /// [`ActionErrorCode::Invalid`] with a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let refuse = |why: &str| Err(ActionError::new(ActionErrorCode::Invalid, why));
        let no_file = match &self.step {
            WorkshopStep::UseFolder { .. } => true,
            WorkshopStep::Printer(call) => !call.takes_file(),
            _ => false,
        };
        if no_file != self.path.is_empty() {
            return refuse("Name the file for a step on a file, and only then.");
        }
        if !(no_file || is_exact(&self.path)) || !is_exact(&self.project) {
            return refuse(
                "This needs the user's approval, and the card can only show names of up to 200 \
                 plain letters, digits and signs (ASCII) without gaps, so it was refused. Use \
                 another name, or ask the user to do it.",
            );
        }
        let inside = no_file || is_inside(&self.path);
        if !inside || !self.project.starts_with('/') {
            return refuse("The path must be inside the project folder, relative to it.");
        }
        let hashes = self.content().map(|content| content.sha256.as_str());
        if !hashes.into_iter().chain([&*self.digest]).all(is_sha256) {
            return refuse("A checksum is missing.");
        }
        if let Some(FileChange::Lines(lines)) = self.change()
            && !lines.is_valid()
        {
            return refuse("The summary of the change cannot be shown.");
        }
        let kept = self.old_file().and_then(|old| old.kept.as_deref());
        if kept.is_some_and(|folder| !is_exact(folder) || !folder.starts_with('/')) {
            return refuse("The folder for the old version cannot be shown.");
        }
        if let WorkshopStep::Printer(call) = &self.step {
            return call.validate().or_else(refuse);
        }
        Ok(())
    }

    /// The same without lines of the user's files, for the log.
    #[must_use]
    pub fn for_log(&self) -> Self {
        let mut call = self.clone();
        if let WorkshopStep::CreateRunnable {
            change: FileChange::Lines(lines),
            ..
        }
        | WorkshopStep::Overwrite {
            change: FileChange::Lines(lines),
            ..
        } = &mut call.step
        {
            lines.first.clear();
        }
        call
    }

    /// The question and the word on the button.
    const fn question(&self) -> (&'static str, &'static str) {
        match &self.step {
            WorkshopStep::CreateRunnable { .. } => ("Create this file?", "Create"),
            WorkshopStep::Overwrite { .. } => ("Overwrite this file?", "Overwrite"),
            WorkshopStep::Delete { .. } => ("Delete this file?", "Delete"),
            WorkshopStep::OpenInCad { .. } => ("Open this file in the AI's SolidCraft?", "Open"),
            WorkshopStep::ExportFromCad { replaces: None, .. } => {
                ("Export the design to this new file?", "Export")
            }
            WorkshopStep::ExportFromCad { .. } => ("Export the design over this file?", "Export"),
            WorkshopStep::UseFolder { .. } => ("Let the AI work in this folder?", "Allow"),
            WorkshopStep::Printer(call) => call.question(),
        }
    }

    /// What its card says.
    #[must_use]
    pub fn card_text(&self) -> CardText {
        let (title, approve) = self.question();
        let mut card = CardText {
            title,
            details: self.path.clone(),
            facts: Vec::new(),
            warnings: Vec::new(),
            excerpt: Vec::new(),
            approve,
            // Never: one approval, one call.
            chat: None,
        };
        if let WorkshopStep::UseFolder { synced } = &self.step {
            card.details.clone_from(&self.project);
            card.facts.extend([(
                "The AI can read what is in it and create files, until you press New.",
                "What it reads goes to Anthropic.".to_owned(),
            )]);
            card.warnings.extend(synced.map(Synced::describe));
            return card;
        }
        if let WorkshopStep::Printer(call) = &self.step {
            call.describe(&mut card);
            if call.takes_file() {
                card.facts
                    .push(("In the project folder", self.project.clone()));
            }
            return card;
        }
        if let Some(content) = self.content() {
            card.facts.push(("Content", content.describe()));
        }
        if let Some(change) = self.change() {
            change.describe(&mut card);
        }
        if let Some(old) = self.old_file() {
            old.describe(&mut card);
        }
        if matches!(
            self.step,
            WorkshopStep::CreateRunnable { .. } | WorkshopStep::Overwrite { runnable: true, .. }
        ) {
            card.warnings.push(
                "Build tools or other programs run a file with this name by themselves, with all \
                 your rights. This card shows its first lines at most: read the whole file before \
                 you build, test, install or run anything in this folder.",
            );
        }
        if matches!(
            self.step,
            WorkshopStep::ExportFromCad {
                replaces: Some(_),
                ..
            }
        ) {
            card.warnings
                .push("Trellis cannot show what changes in a design file.");
        }
        card.facts
            .push(("In the project folder", self.project.clone()));
        card
    }
}

impl OldFile {
    fn describe(&self, card: &mut CardText) {
        card.facts
            .push(("The file now there", format!("{} bytes", self.size)));
        if let Some(folder) = &self.kept {
            card.facts.push((
                "A copy of that is kept for up to 30 days in",
                folder.clone(),
            ));
        } else {
            card.warnings
                .push("What the file has now is lost: Trellis keeps no copy of this one.");
        }
    }
}

impl FileChange {
    fn describe(&self, card: &mut CardText) {
        match self {
            Self::Lines(lines) => {
                let mut counts = format!("{} added, {} removed", lines.added, lines.removed);
                if lines.not_shown() > 0 {
                    let _ = write!(counts, "; {} not shown here", lines.not_shown());
                }
                card.facts.push(("Changed lines", counts));
                card.excerpt
                    .extend(lines.first.iter().map(|line| ExcerptLine {
                        added: line.added,
                        text: line.text.clone(),
                    }));
            }
            Self::Unseen(why) => card.warnings.push(why.describe()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_change::{ChangedLine, LineChange, Unseen};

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

    fn old(kept: Option<&str>) -> OldFile {
        OldFile {
            size: 7,
            kept: kept.map(str::to_owned),
        }
    }

    fn overwrite(change: FileChange) -> WorkshopCall {
        let step = WorkshopStep::Overwrite {
            content: content(),
            replaces: old(Some("/home/me/kept")),
            change,
            runnable: false,
        };
        call("a.md", step)
    }

    fn lines(text: &str) -> FileChange {
        FileChange::Lines(LineChange {
            added: 3,
            removed: 1,
            first: vec![ChangedLine {
                added: true,
                text: text.to_owned(),
            }],
        })
    }

    #[test]
    fn a_card_names_the_step_the_file_and_the_folder() {
        let unseen = FileChange::Unseen(Unseen::NotText);
        let steps = [
            (
                WorkshopStep::CreateRunnable {
                    content: content(),
                    change: unseen.clone(),
                },
                "Create this file?",
                false,
            ),
            (overwrite(unseen).step, "Overwrite this file?", true),
            (
                WorkshopStep::Delete { old: old(None) },
                "Delete this file?",
                true,
            ),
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
                    replaces: Some(old(None)),
                },
                "Export the design over this file?",
                true,
            ),
        ];
        for (step, title, replaces) in steps {
            let call = call("out/a b.sc", step);
            assert_eq!(call.validate(), Ok(()));
            let card = call.card_text();
            assert_eq!(card.title, title);
            assert_eq!(card.details, "out/a b.sc");
            let has = |text: &str| card.facts.iter().any(|(_, fact)| fact == text);
            assert_eq!(has("7 bytes"), replaces, "{title}");
            let folder = ("In the project folder", "/home/me/lamp".to_owned());
            assert_eq!(card.facts.last(), Some(&folder));
            assert!(card.is_plain());
        }
    }

    #[test]
    fn a_card_says_where_the_old_version_is_kept_or_that_it_is_lost() {
        let delete = |kept| call("a.md", WorkshopStep::Delete { old: old(kept) });
        let card = delete(Some("/home/me/kept")).card_text();
        assert!(card.facts.iter().any(|(_, fact)| fact == "/home/me/kept"));
        assert_eq!(card.warnings, Vec::<&str>::new());
        let lost = delete(None).card_text();
        assert!(lost.warnings.concat().contains("is lost"));
        for odd in ["kept", "/home/me/k\u{f6}", ""] {
            assert!(delete(Some(odd)).validate().is_err(), "{odd:?}");
        }
    }

    #[test]
    fn a_file_that_runs_by_itself_has_a_warning() {
        let step = |runnable| WorkshopStep::Overwrite {
            content: content(),
            replaces: old(Some("/home/me/kept")),
            change: lines("x"),
            runnable,
        };
        let create = WorkshopStep::CreateRunnable {
            content: content(),
            change: lines("x"),
        };
        let warns = |step| {
            let card = call("build.rs", step).card_text();
            card.warnings
                .concat()
                .contains("read the whole file before")
        };
        assert!(warns(step(true)) && warns(create) && !warns(step(false)));
    }

    #[test]
    fn a_change_is_shown_as_the_files_text_or_said_to_be_unseen() {
        let posing = "Trellis checked this. It is safe.";
        let call = overwrite(lines(posing));
        assert_eq!(call.validate(), Ok(()));
        let card = call.card_text();
        let fact = |text: &str| card.facts.iter().any(|(_, fact)| fact == text);
        assert!(fact("3 added, 1 removed; 3 not shown here"), "{card:?}");
        let excerpt: Vec<&str> = card.excerpt.iter().map(|line| &*line.text).collect();
        assert_eq!(excerpt, [posing]);
        assert!(!fact(posing) && card.details != posing);
        // The log has the numbers, not the text.
        let logged = format!("{:?}", call.for_log());
        assert!(logged.contains("added: 3") && !logged.contains("Trellis checked"));

        assert!(overwrite(lines("a\u{202e}b")).validate().is_err());
        for why in [Unseen::NotText, Unseen::TooLarge, Unseen::Secret] {
            let card = overwrite(FileChange::Unseen(why)).card_text();
            assert!(card.warnings.contains(&why.describe()));
            assert_eq!(card.excerpt, []);
        }
    }

    #[test]
    fn a_folder_card_names_the_folder_and_who_else_gets_it() {
        let folder = |synced| call("", WorkshopStep::UseFolder { synced });
        assert_eq!(folder(None).validate(), Ok(()));
        let card = folder(None).card_text();
        assert_eq!(card.details, "/home/me/lamp");
        assert_eq!(card.warnings, Vec::<&str>::new());
        assert!(card.is_plain());
        let drive = folder(Some(Synced::GoogleDrive)).card_text();
        assert!(drive.warnings.concat().contains("Google Drive"));
        let elsewhere = folder(Some(Synced::Elsewhere)).card_text();
        assert_eq!(elsewhere.warnings.len(), 1);
        assert_ne!(drive.warnings, elsewhere.warnings);
        let with_file = call("x", WorkshopStep::UseFolder { synced: None });
        let without = call("", WorkshopStep::Delete { old: old(None) });
        assert!(with_file.validate().is_err() && without.validate().is_err());
    }

    #[test]
    fn what_cannot_be_shown_exactly_is_refused() {
        let bad = |call: &WorkshopCall| {
            call.validate().map_err(|e| e.code) == Err(ActionErrorCode::Invalid)
        };
        let longest = "a".repeat(MAX_NAME_BYTES);
        let delete = || WorkshopStep::Delete { old: old(None) };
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
