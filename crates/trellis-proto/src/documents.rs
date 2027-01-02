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
//! * Before every document an application may run part of ([`DocumentRisk`]), and before anything
//!   in a synced folder ([`DocumentPlace::Synced`]), each time.
//! * Before anything else: a document outside the trusted folders, a folder, or an application
//!   the AI chose ([`crate::known_apps`]). Here the user may allow the same for the rest of the
//!   chat ([`ChatScope`]).
//!
//! [`Document::permission`] is the one place that says which. It goes by what the compositor
//! found, not by what the AI asked for.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ai_actions::{ActionError, ActionErrorCode, DesktopAction};
use crate::confirm::CardText;
use crate::desktop_apps::is_app_id;
use crate::known_apps::KNOWN_APPS;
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

impl DocumentRisk {
    const fn warning(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Formulas => Some(
                "This table has formulas, which can load things from the internet or start \
                 programs",
            ),
            Self::RemotePictures => Some(
                "This document may load pictures from the internet when shown, and their \
                 addresses can carry information out",
            ),
            Self::Office => Some(
                "Office files can contain macros (small programs) and can load things from the \
                 internet",
            ),
            Self::OldOffice => Some(
                "This old Office format can hide macros (small programs) where Trellis cannot \
                 check for them. Open it only if you know who made it",
            ),
        }
    }
}

/// Where a document or folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentPlace {
    /// In one of the two trusted folders.
    Trusted,
    /// Elsewhere in the user's home folder.
    Home,
    /// In a folder that a program keeps in step with other computers.
    Synced,
}

/// What is opened, and with what.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenAs {
    /// A document, in the user's default application.
    Default,
    /// A document, in an application the AI chose.
    Chosen,
    /// A folder.
    Folder,
    /// A folder, with a shell in it.
    Shell,
}

/// What the AI asks to open.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenRequest {
    /// Path of the document or folder, absolute or starting with `~/`.
    pub path: String,
    /// Desktop-file id of the application; the user's default one if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Options for that application.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

impl OpenRequest {
    /// What `action` asks to open, if it is of that kind.
    #[must_use]
    pub fn from_action(action: &DesktopAction) -> Option<Self> {
        match action {
            DesktopAction::OpenDocument { path } => Some(Self {
                path: path.clone(),
                ..Self::default()
            }),
            DesktopAction::OpenWith {
                app_id,
                path,
                options,
            } => Some(Self {
                path: path.clone(),
                app: Some(app_id.clone()),
                options: options.clone(),
            }),
            _ => None,
        }
    }

    /// The same as an action, to be checked and logged as one. Options without an application
    /// make an action that is refused.
    #[must_use]
    pub fn into_action(self) -> DesktopAction {
        match self.app {
            None if self.options.is_empty() => DesktopAction::OpenDocument { path: self.path },
            app => DesktopAction::OpenWith {
                app_id: app.unwrap_or_default(),
                path: self.path,
                options: self.options,
            },
        }
    }
}

/// How a document may come to be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// The user agrees once for all documents like it, for good.
    Standing,
    /// The user agrees to this one, or to the same during this chat.
    Chat,
    /// The user agrees each time.
    Once,
}

/// The one answer to the AI for whatever is not in a trusted folder and is not opened after all.
/// What the reason was would tell it what is there, without the user having been asked.
#[must_use]
pub fn unavailable() -> ActionError {
    ActionError::new(
        ActionErrorCode::NotFound,
        "That cannot be opened from here. Either nothing is there that may be opened, or the user \
         cannot be asked now; you are not told which. Do not try other paths. Tell the user, who \
         can open it.",
    )
}

/// What "for this chat" covers: this and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatScope {
    app: String,
    options: Vec<String>,
    how: OpenAs,
    /// The folder itself, or the one the documents are directly in.
    folder: String,
    /// [`Document::folder_stamp`]: another folder in its place is not covered.
    folder_stamp: String,
}

/// A document or folder as the compositor found it.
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
    /// Where it is.
    pub place: DocumentPlace,
    /// What it is, and how its application was chosen.
    pub how: OpenAs,
    /// The application's options, all of them. Empty for the user's default application, which
    /// is started as its desktop file says.
    #[serde(default)]
    pub options: Vec<String>,
    /// Changes with the file. Compared only, never shown.
    pub stamp: String,
    /// Changes when the folder it is directly in, or it itself if it is one, is replaced by
    /// another. Compared only. Without it nothing can be allowed for a chat.
    #[serde(default)]
    pub folder_stamp: String,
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

    /// How it may come to be opened.
    #[must_use]
    pub const fn permission(&self) -> Permission {
        match (self.risk, self.place, self.how) {
            (DocumentRisk::None, DocumentPlace::Trusted, OpenAs::Default) => Permission::Standing,
            (DocumentRisk::None, DocumentPlace::Trusted | DocumentPlace::Home, _) => {
                Permission::Chat
            }
            _ => Permission::Once,
        }
    }

    /// What "for this chat" covers if it is said about this one; `None` if it cannot be.
    #[must_use]
    pub fn chat_scope(&self) -> Option<ChatScope> {
        let folder = match self.how {
            OpenAs::Folder | OpenAs::Shell => self.path.as_str(),
            OpenAs::Default | OpenAs::Chosen => match self.path.rsplit_once('/')? {
                ("", _) => "/",
                (folder, _) => folder,
            },
        };
        let possible = self.permission() == Permission::Chat && !self.folder_stamp.is_empty();
        possible.then(|| ChatScope {
            app: self.app.clone(),
            options: self.options.clone(),
            how: self.how,
            folder: folder.to_owned(),
            folder_stamp: self.folder_stamp.clone(),
        })
    }

    /// The request that leads to this again.
    #[must_use]
    pub fn request(&self) -> OpenRequest {
        OpenRequest {
            path: self.path.clone(),
            app: (self.how != OpenAs::Default).then(|| self.app.clone()),
            options: self.options.clone(),
        }
    }

    /// What the panel says was opened.
    #[must_use]
    pub fn label(&self) -> String {
        match self.how {
            OpenAs::Default | OpenAs::Chosen => self.name().to_owned(),
            OpenAs::Folder | OpenAs::Shell => {
                format!("the folder {} in {}", self.name(), self.app_name)
            }
        }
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
        let options = self.options.iter().all(|option| is_plain(option));
        if shown && options && is_app_id(&self.app) && is_plain(&self.app) {
            return Ok(());
        }
        Err(ActionError::new(
            ActionErrorCode::Unsupported,
            "The user has to be asked before this is opened, but its path or application cannot \
             be shown exactly: it is very long, or has accents or symbols. Tell them where it is \
             instead.",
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
    /// The AI has read from the web in this conversation: a yes is good for this once, whatever
    /// the document is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_web: bool,
}

/// Said unless the application shows more ([`crate::known_apps::KnownApp::shows_more`]).
pub(crate) const READS: &str =
    "The AI can read what it opens, and what it reads goes to its provider";

impl DocumentOffer {
    /// Checks that it can be shown, and that only a plain document asks for more than itself.
    ///
    /// # Errors
    /// Why not, as a sentence for the model.
    pub fn validate(&self) -> Result<(), ActionError> {
        let once = self.after_web || self.document.permission() != Permission::Standing;
        if self.standing && once {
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
        let document = &self.document;
        let app = if is_plain(&document.app_name) {
            format!("{} ({})", document.app_name, document.app)
        } else {
            document.app.clone()
        };
        let mut facts = vec![("Opens in", app)];
        if !document.options.is_empty() {
            facts.push(("With the options", document.options.join(" ")));
        }
        let chat = document.chat_scope().filter(|_| !self.after_web);
        if let Some(scope) = &chat {
            let covers = match scope.how {
                OpenAs::Default | OpenAs::Chosen => "other plain documents directly in that folder",
                OpenAs::Folder | OpenAs::Shell => "the same again, until you press New or lock",
            };
            // The path is above, and a card that is too high cannot be approved.
            facts.push(("\"For this chat\" also covers", covers.to_owned()));
        }
        CardText {
            title: self.title(),
            details: document.path.clone(),
            facts,
            warnings: self.warnings(),
            excerpt: Vec::new(),
            approve: if self.standing { "Allow" } else { "Open" },
            chat: chat.map(|_| "For this chat"),
        }
    }

    const fn title(&self) -> &'static str {
        match self.document.how {
            _ if self.standing => "Let the AI open this document, and others later?",
            OpenAs::Default | OpenAs::Chosen => "Open this document, this one time?",
            OpenAs::Folder => "Open this folder?",
            OpenAs::Shell => "Open a terminal in this folder?",
        }
    }

    fn warnings(&self) -> Vec<&'static str> {
        let document = &self.document;
        let known = KNOWN_APPS.iter().find(|known| known.id == document.app);
        let mut warnings = vec![known.and_then(|known| known.shows_more).unwrap_or(READS)];
        if self.standing {
            warnings.push(
                "From now on it opens documents in Projects and TrellisWorkspace without asking",
            );
        }
        if self.after_web {
            warnings.push(
                "The AI has read text from the web or a log in this conversation, so it asks each time",
            );
        }
        if document.how == OpenAs::Shell {
            warnings.push(
                "A shell starts there, and its own set-up may run things it finds in the folder",
            );
        }
        if document.place == DocumentPlace::Synced {
            warnings.push(
                "This is in a synced folder: what is changed there also changes on other computers",
            );
        }
        warnings.extend(document.risk.warning());
        warnings
    }
}

/// What the compositor is asked to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentStep {
    /// Say what this is, as the AI asked for it. Opens nothing.
    Inspect(OpenRequest),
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
            after_web: false,
            document: Document {
                path: path.to_owned(),
                app: "writer".to_owned(),
                app_name: "Writer".to_owned(),
                risk,
                place: DocumentPlace::Trusted,
                how: OpenAs::Default,
                options: Vec::new(),
                stamp: "1".to_owned(),
                folder_stamp: "2".to_owned(),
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

    fn at(place: DocumentPlace, how: OpenAs, risk: DocumentRisk) -> Document {
        Document {
            place,
            how,
            ..offer("/home/me/Documents/a.md", risk, false).document
        }
    }

    #[test]
    fn who_is_asked_how_often() {
        use DocumentPlace::{Home, Synced, Trusted};
        use OpenAs::{Chosen, Default, Folder, Shell};
        let risks = [
            DocumentRisk::Formulas,
            DocumentRisk::RemotePictures,
            DocumentRisk::Office,
            DocumentRisk::OldOffice,
        ];
        for place in [Trusted, Home, Synced] {
            for how in [Default, Chosen, Folder, Shell] {
                let plain = at(place, how, DocumentRisk::None);
                let want = match (place, how) {
                    (Trusted, Default) => Permission::Standing,
                    (Synced, _) => Permission::Once,
                    _ => Permission::Chat,
                };
                assert_eq!(plain.permission(), want, "{place:?} {how:?}");
                for risk in risks {
                    let warned = at(place, how, risk);
                    assert_eq!(warned.permission(), Permission::Once, "{place:?} {how:?}");
                    assert_eq!(warned.chat_scope(), None);
                }
                // The card has the second button exactly then, and says what it covers.
                for standing in [false, true] {
                    let offer = DocumentOffer {
                        after_web: false,
                        document: plain.clone(),
                        standing,
                    };
                    let allowed = !standing || want == Permission::Standing;
                    assert_eq!(offer.validate().is_ok(), allowed);
                    let card = offer.card_text();
                    let covers = card
                        .facts
                        .iter()
                        .any(|(what, _)| what.contains("For this chat"));
                    assert_eq!(card.chat.is_some(), want == Permission::Chat);
                    assert_eq!(covers, card.chat.is_some());
                    assert!(card.is_plain());
                    let synced = card.warnings.iter().any(|w| w.contains("synced"));
                    assert_eq!(synced, place == Synced);
                }
            }
        }
    }

    #[test]
    fn a_chat_covers_one_folder_one_application_and_its_options() {
        let first = at(DocumentPlace::Home, OpenAs::Default, DocumentRisk::None);
        let scope = first.chat_scope();
        let with = |change: &dyn Fn(&mut Document)| {
            let mut other = first.clone();
            change(&mut other);
            other.chat_scope()
        };
        assert!(scope.is_some());
        assert_eq!(
            with(&|d| "/home/me/Documents/b.pdf".clone_into(&mut d.path)),
            scope
        );
        for (what, other) in [
            (
                "below",
                with(&|d| "/home/me/Documents/x/b.md".clone_into(&mut d.path)),
            ),
            ("above", with(&|d| "/home/me/b.md".clone_into(&mut d.path))),
            (
                "beside",
                with(&|d| "/home/me/Documents2/b.md".clone_into(&mut d.path)),
            ),
            ("application", with(&|d| "other".clone_into(&mut d.app))),
            (
                "options",
                with(&|d| d.options.push("--fullscreen".to_owned())),
            ),
            ("chosen", with(&|d| d.how = OpenAs::Chosen)),
            (
                "another folder of that name",
                with(&|d| "3".clone_into(&mut d.folder_stamp)),
            ),
            (
                "the folder itself",
                with(&|d| {
                    d.how = OpenAs::Folder;
                    "/home/me/Documents".clone_into(&mut d.path);
                }),
            ),
        ] {
            assert!(other.is_some() && other != scope, "{what}");
        }
        let shell = at(DocumentPlace::Home, OpenAs::Shell, DocumentRisk::None);
        let in_folder = |path: &str| {
            Document {
                path: path.to_owned(),
                ..shell.clone()
            }
            .chat_scope()
        };
        let one = in_folder("/home/me/a");
        assert_eq!(one, in_folder("/home/me/a"));
        for other in ["/home/me/b", "/home/me", "/home/me/a/b"] {
            assert_ne!(one, in_folder(other), "{other}");
        }
        assert_ne!(
            shell.chat_scope(),
            at(DocumentPlace::Home, OpenAs::Folder, DocumentRisk::None).chat_scope()
        );
    }

    #[test]
    fn a_folder_nobody_identified_is_not_allowed_for_a_chat() {
        let unknown = Document {
            folder_stamp: String::new(),
            ..at(DocumentPlace::Home, OpenAs::Folder, DocumentRisk::None)
        };
        assert_eq!(unknown.chat_scope(), None);
        let card = DocumentOffer {
            after_web: false,
            document: unknown,
            standing: false,
        }
        .card_text();
        assert_eq!(card.chat, None);
    }

    /// The picture viewer and the file manager show more than what was asked for.
    #[test]
    fn the_card_says_what_else_the_application_shows() {
        for how in [OpenAs::Default, OpenAs::Chosen, OpenAs::Folder] {
            let warned = |app: &str, words: &str| {
                let document = Document {
                    app: app.to_owned(),
                    ..at(DocumentPlace::Home, how, DocumentRisk::None)
                };
                let card = DocumentOffer {
                    after_web: false,
                    document,
                    standing: false,
                }
                .card_text();
                card.warnings.iter().any(|warning| warning.contains(words))
            };
            assert!(warned("org.kde.gwenview", "all pictures"), "{how:?}");
            assert!(warned("org.kde.dolphin", "names of all files"), "{how:?}");
            for words in ["all pictures", "names of all files"] {
                assert!(!warned("foot", words) && !warned("writer", words));
            }
        }
    }

    #[test]
    fn a_request_and_its_action_say_the_same() {
        let plain = OpenRequest {
            path: "~/a.md".to_owned(),
            ..OpenRequest::default()
        };
        let with = OpenRequest {
            app: Some("foot".to_owned()),
            options: vec!["--maximized".to_owned()],
            ..plain.clone()
        };
        for request in [plain.clone(), with] {
            let action = request.clone().into_action();
            assert!(action.validate().is_ok());
            assert_eq!(OpenRequest::from_action(&action), Some(request));
        }
        let odd = OpenRequest {
            options: vec!["--maximized".to_owned()],
            ..plain
        };
        assert!(odd.into_action().validate().is_err(), "options for nothing");
    }
}
