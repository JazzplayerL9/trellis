//! Switching the panel to a workshop chat and back, by typing.
//!
//! `/workshop ~/Projects/lamp` binds the panel to one project folder: from then on every
//! question runs `trellis-ai ask --workshop FOLDER`, a separate conversation in which the AI
//! has that folder's files and nothing else. `/chat` goes back to the normal one. Both are
//! handled here and never sent to a model, and nothing a model says can switch. `/workshop` alone
//! is for the project of the scene the user started ([`trellis_proto::current_project`]).
//!
//! This only turns what was typed into a path, and creates `~/TrellisWorkspace` the first time a
//! folder in it is named; `trellis-ai` decides whether the folder can be a project, refuses with
//! a sentence if not, and asks the user first about one outside the two trusted folders.

use std::path::{Path, PathBuf};

use trellis_proto::trusted_folders::create_workspace_for;

/// Something typed that is for the panel, not the AI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Switch {
    /// `/workshop FOLDER`: work on this project.
    Workshop(PathBuf),
    /// `/chat`: back to the normal conversation.
    Chat,
    /// It cannot be done; why.
    Refused(&'static str),
}

/// What `text` asks of the panel, or `None` if it is a question for the AI. `home` replaces a
/// leading `~`, and `current` finds the project of the scene.
#[must_use]
pub fn parse(
    text: &str,
    home: Option<&Path>,
    current: impl FnOnce() -> Option<PathBuf>,
) -> Option<Switch> {
    let text = text.trim();
    let (word, rest) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(word, rest)| (word, rest.trim()));
    match (word, rest) {
        ("/chat", "") => Some(Switch::Chat),
        ("/workshop", "") => Some(current().map_or(
            Switch::Refused("Type /workshop and a project folder, or start a scene that has one."),
            Switch::Workshop,
        )),
        ("/workshop", folder) => Some(at(folder, home)),
        _ => None,
    }
}

fn at(folder: &str, home: Option<&Path>) -> Switch {
    let path = match (folder.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(folder),
    };
    // If it cannot be created there is no such folder, which is said below.
    let _ = home.map(|home| create_workspace_for(home, &path));
    if !path.is_absolute() {
        Switch::Refused("Give the whole folder path, like ~/Projects/lamp.")
    } else if path.is_dir() {
        Switch::Workshop(path)
    } else {
        Switch::Refused("There is no such folder.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_is_there_once_it_is_named() -> std::io::Result<()> {
        let home = std::env::temp_dir().join(format!("trellis-ws-parse-{}", std::process::id()));
        std::fs::create_dir_all(&home)?;
        let made = home.join("TrellisWorkspace");
        assert!(parse("/workshop ~/Projects/a", Some(&home), || None).is_some());
        assert!(!made.exists());
        let missing = parse("/workshop ~/TrellisWorkspace/a", Some(&home), || None);
        assert!(matches!(missing, Some(Switch::Refused(_))));
        assert!(made.is_dir());
        std::fs::remove_dir_all(home)
    }

    #[test]
    fn only_the_two_commands_are_taken() {
        let home = std::env::temp_dir();
        let parsed = |text: &str| parse(text, Some(&home), || None);
        let lamp = || Some(PathBuf::from("/lamp"));
        let of_scene = parse("/workshop ", Some(&home), lamp);
        assert_eq!(of_scene, Some(Switch::Workshop("/lamp".into())));
        assert_eq!(parsed(" /chat "), Some(Switch::Chat));
        assert_eq!(parsed("/workshop ~"), Some(Switch::Workshop(home.join(""))));
        let root = Some(Switch::Workshop("/".into()));
        assert_eq!(parsed("/workshop   /\n"), root);
        for refused in [
            "/workshop",
            "/workshop lamp",
            "/workshop ~other/x",
            "/workshop ~/no such folder",
            "/workshop /etc/hostname",
        ] {
            let got = parsed(refused);
            assert!(
                matches!(got, Some(Switch::Refused(_))),
                "{refused}: {got:?}"
            );
        }
        for question in ["/workshops ~", "/chat with me", "open /workshop ~", "~", ""] {
            assert_eq!(parsed(question), None, "{question}");
        }
    }
}
