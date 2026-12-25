//! The user's settings that decide what the panel may do: whether the AI may propose commands,
//! and `[ai.voice]`.
//!
//! They are read when the panel opens, for each question and each time the user starts to talk,
//! so that a change in the file counts at once, as it does for `trellis-ai`, which reads the
//! file for each question, and for the supervisor, which watches it. Unlike the look of the
//! panel, which falls back to defaults, a file that cannot be read or is not valid allows
//! nothing here: it may be meant to turn something off.
//!
//! # Research
//! `ssh(1)` (behaviour only) reads its configuration for each connection and refuses to go on
//! with one it cannot read, rather than leave settings out.

use std::io;

use trellis_proto::ai_voice_config::AiVoiceConfig;
use trellis_proto::{ActionGroup, TrellisConfig};

use super::app::App;

/// See the [module docs](self). The default allows nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Settings {
    /// The AI may propose commands.
    pub(super) commands: bool,
    /// `[ai.voice]`.
    pub(super) voice: AiVoiceConfig,
    /// The file could not be used.
    pub(super) broken: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            commands: false,
            voice: AiVoiceConfig {
                enabled: false,
                listen: false,
                ..AiVoiceConfig::default()
            },
            broken: true,
        }
    }
}

impl Settings {
    /// Reads the user's file: `trellis.toml`, or `config.toml` if there is no such file.
    fn read() -> Self {
        let dir = trellis_proto::xdg::base_dir(trellis_proto::xdg::BaseDir::Config);
        Self::from_files(|name| {
            dir.as_ref().map_or_else(
                || Err(io::ErrorKind::NotFound.into()),
                |dir| std::fs::read_to_string(dir.join("trellis").join(name)),
            )
        })
    }

    fn from_files(read: impl Fn(&str) -> io::Result<String>) -> Self {
        let missing = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        let text = match read("trellis.toml") {
            Err(e) if missing(&e) => read("config.toml"),
            text => text,
        };
        let config = match text {
            Ok(text) => TrellisConfig::parse_and_validate(&text).ok(),
            Err(e) if missing(&e) => Some(TrellisConfig::default()),
            Err(_) => None,
        };
        config.map_or_else(Self::default, |config| Self {
            commands: config.ai.actions.allows(ActionGroup::Terminal),
            voice: config.ai.voice,
            broken: false,
        })
    }

    /// Why the user cannot talk, if so.
    pub(super) const fn why_deaf(&self) -> Option<&'static str> {
        if self.voice.listen {
            None
        } else if self.broken {
            Some("Not listening: trellis.toml cannot be read or has a mistake")
        } else {
            Some("Listening is turned off ([ai.voice] listen)")
        }
    }

    /// What to say of a command that went away; `expired` if its time was over.
    pub(super) const fn why_gone(&self, expired: bool) -> &'static str {
        if expired {
            "The proposal has expired"
        } else if self.commands {
            "The command was withdrawn"
        } else {
            "The command was withdrawn: the settings no longer allow any ([ai.actions])"
        }
    }
}

impl App {
    /// Takes the settings as they are in the file now.
    pub(super) fn read_settings(&mut self) {
        self.settings = Settings::read();
        self.configure_listening();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: &str = "[ai.actions]\nallow = [\"terminal\"]\n[ai.voice]\nenabled = true\n";

    fn from(main: Result<&str, io::ErrorKind>, other: Result<&str, io::ErrorKind>) -> Settings {
        Settings::from_files(|name| {
            let file = if name == "trellis.toml" { main } else { other };
            file.map(str::to_owned).map_err(io::Error::from)
        })
    }

    #[test]
    fn a_file_that_cannot_be_used_allows_nothing() {
        const NONE: Result<&str, io::ErrorKind> = Err(io::ErrorKind::NotFound);
        for on in [from(Ok(ON), NONE), from(NONE, Ok(ON))] {
            assert!(on.commands && on.voice.enabled && on.voice.listen && !on.broken);
            assert_eq!(on.why_deaf(), None);
        }
        // The second file is not asked when the first is there and bad.
        for bad in [
            from(Ok("[ai.actions\n"), Ok(ON)),
            from(
                Ok("[bar]\nheight_px = 0\n[ai.actions]\nallow = [\"terminal\"]\n"),
                NONE,
            ),
            from(Err(io::ErrorKind::PermissionDenied), Ok(ON)),
            from(Err(io::ErrorKind::InvalidData), Ok(ON)),
            from(NONE, Err(io::ErrorKind::PermissionDenied)),
        ] {
            assert_eq!(bad, Settings::default());
            assert!(!bad.commands && !bad.voice.enabled && !bad.voice.listen);
            assert!(bad.why_deaf().is_some_and(|why| why.contains("mistake")));
        }
    }

    #[test]
    fn no_file_means_the_defaults() {
        let none = || Err(io::ErrorKind::NotFound);
        let fresh = from(none(), none());
        assert!(!fresh.commands && !fresh.broken);
        assert_eq!(fresh.voice, AiVoiceConfig::default());
        let off = from(Ok("[ai.voice]\nlisten = false\n"), none());
        assert!(off.why_deaf().is_some_and(|why| why.contains("turned off")));
    }

    #[test]
    fn a_command_that_went_away_has_a_reason() {
        let off = Settings::default();
        let on = Settings {
            commands: true,
            ..Settings::default()
        };
        assert!(off.why_gone(true).contains("expired"));
        assert!(off.why_gone(false).contains("[ai.actions]"));
        assert!(!on.why_gone(false).contains("[ai.actions]"));
    }
}
