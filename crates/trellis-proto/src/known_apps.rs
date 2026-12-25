//! The applications the AI may start in a folder, or with options: a short list, not a filter.
//!
//! An application's options can make it run something, load a plug-in, read another
//! configuration or go online, and what they do changes between versions. So nothing is
//! forbidden here; what is not in [`KNOWN_APPS`] does not exist. An entry has only options
//! without a free value, each confirmed by the application's own documentation, and says exactly
//! what command line the installed desktop file must have: options added behind another one
//! (`foot -e tmux`) could mean something else.
//!
//! Everything else goes through a command the user reads and approves
//! ([`crate::terminal_command`]).
//!
//! # Research
//! - **foot(1)**, **kitty(1)**, the **Dolphin** handbook ("Command line options") and
//!   **Gwenview**'s option table.
//! - The desktop files and options of foot 1.29.0, kitty 0.51.1, Dolphin and Gwenview 26.12.0, as
//!   installed.
//! - **CWE-88** (argument injection): folders are absolute paths, so none can be taken for an
//!   option, and each is one argument.

use crate::ai_actions::{ActionError, ActionErrorCode};

/// Which documents an application is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakesDocuments {
    /// None, only folders.
    No,
    /// Pictures.
    Pictures,
}

/// One application on the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownApp {
    /// Its desktop-file id.
    pub id: &'static str,
    /// The command line its desktop file has, without field codes. With any other it is not the
    /// application this entry is about.
    pub command: &'static str,
    /// An option it always gets, shown on the card like the others.
    pub always: Option<&'static str>,
    /// The options the AI may choose.
    pub options: &'static [&'static str],
    /// What stands directly before the folder in its argument.
    pub folder_prefix: &'static str,
    /// A shell starts in the folder.
    pub shell: bool,
    /// The documents it may be given.
    pub documents: TakesDocuments,
    /// What a card says about what the AI may see, if that is more than what was opened.
    pub shows_more: Option<&'static str>,
    /// It always opens a window of its own, so nothing appears in one the user types in.
    pub own_window: bool,
}

/// The list. Every entry takes a folder.
pub const KNOWN_APPS: [KnownApp; 4] = [
    KnownApp {
        id: "foot",
        command: "foot",
        always: None,
        options: &["--maximized", "--fullscreen"],
        folder_prefix: "--working-directory=",
        shell: true,
        documents: TakesDocuments::No,
        shows_more: None,
        own_window: true,
    },
    KnownApp {
        id: "kitty",
        command: "kitty",
        always: None,
        options: &["--start-as=maximized", "--start-as=fullscreen"],
        folder_prefix: "--directory=",
        shell: true,
        documents: TakesDocuments::No,
        shows_more: None,
        own_window: true,
    },
    KnownApp {
        id: "org.kde.dolphin",
        command: "dolphin",
        always: Some("--new-window"),
        options: &[],
        folder_prefix: "",
        shell: false,
        documents: TakesDocuments::No,
        shows_more: Some(
            "The AI may see the names of all files in the folder, and what it sees goes to its \
             provider",
        ),
        own_window: true,
    },
    KnownApp {
        id: "org.kde.gwenview",
        command: "gwenview",
        always: None,
        options: &["--fullscreen", "--slideshow"],
        folder_prefix: "",
        shell: false,
        documents: TakesDocuments::Pictures,
        shows_more: Some(
            "The AI may see all pictures in the folder, and what it sees goes to its provider",
        ),
        own_window: false,
    },
];

impl KnownApp {
    /// The entry with this id.
    ///
    /// # Errors
    /// A sentence for the model with the ids there are.
    pub fn find(id: &str) -> Result<&'static Self, ActionError> {
        KNOWN_APPS.iter().find(|app| app.id == id).ok_or_else(|| {
            ActionError::new(
                ActionErrorCode::Unsupported,
                format!(
                    "Only these can be started in a folder or with options: {}. Use launch_app \
                     to start another one without any, or tell the user.",
                    KNOWN_APPS.map(|app| app.id).join(", ")
                ),
            )
        })
    }

    /// `chosen` with [`Self::always`], each once and in the order of the list, so that the same
    /// choice always reads the same.
    ///
    /// # Errors
    /// A sentence for the model if one is not on the list.
    pub fn options(&self, chosen: &[String]) -> Result<Vec<String>, ActionError> {
        let known = || self.always.iter().chain(self.options);
        if chosen.iter().any(|option| !known().any(|k| k == option)) {
            return Err(ActionError::new(
                ActionErrorCode::Unsupported,
                format!(
                    "{} takes only these options here: {}. Do not try others; tell the user \
                     instead.",
                    self.id,
                    if self.options.is_empty() {
                        "none".to_owned()
                    } else {
                        self.options.join(", ")
                    }
                ),
            ));
        }
        Ok(known()
            .filter(|k| Some(*k) == self.always.as_ref() || chosen.iter().any(|c| c == *k))
            .map(|k| (*k).to_owned())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn only_what_is_on_the_list_exists() -> Result<(), ActionError> {
        let foot = KnownApp::find("foot")?;
        assert_eq!(foot.options(&[])?, Vec::<String>::new());
        let both = words(&["--maximized", "--fullscreen"]);
        let turned = words(&["--fullscreen", "--maximized", "--fullscreen"]);
        assert_eq!(foot.options(&turned)?, both, "one order, each once");
        for bad in [
            "-e",
            "-c",
            "--config=/x",
            "--override=shell=sh",
            "--working-directory=/",
            "--",
            "sh",
            "--Maximized",
            "--maximized ",
            "--start-as=fullscreen",
            "",
        ] {
            assert!(foot.options(&words(&[bad])).is_err(), "{bad}");
            assert!(
                foot.options(&words(&["--maximized", bad])).is_err(),
                "{bad}"
            );
        }
        for id in [
            "",
            "Foot",
            "footclient",
            "firefox",
            "org.wezfurlong.wezterm",
        ] {
            assert!(KnownApp::find(id).is_err(), "{id}");
        }
        let dolphin = KnownApp::find("org.kde.dolphin")?;
        assert_eq!(dolphin.options(&[])?, ["--new-window"]);
        assert_eq!(
            dolphin.options(&words(&["--new-window"]))?,
            ["--new-window"]
        );
        assert!(dolphin.options(&words(&["--daemon"])).is_err());
        Ok(())
    }

    /// A reminder for whoever adds one: no value the AI could fill in, nothing that runs, loads
    /// or connects.
    #[test]
    fn no_entry_has_an_option_that_runs_something() {
        for app in KNOWN_APPS {
            assert!(!app.command.contains(char::is_whitespace), "{}", app.id);
            for option in app.always.iter().chain(app.options) {
                assert!(
                    option.starts_with("--") && !option.ends_with('='),
                    "{option}"
                );
                for word in [
                    "exec",
                    "command",
                    "config",
                    "plugin",
                    "url",
                    "session",
                    "server",
                    "listen",
                    "hold",
                    "override",
                    "watcher",
                    "single-instance",
                    "daemon",
                    "socket",
                ] {
                    assert!(!option.contains(word), "{option}");
                }
            }
        }
    }
}
