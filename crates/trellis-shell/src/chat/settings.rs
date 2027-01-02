//! The user's settings that decide what the panel may do: what the AI may ask the user about
//! (`[ai.actions]`), whether it may look things up (`[ai.web]`), `[ai.voice]` and
//! `[ai.workflow]`.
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
use trellis_proto::ai_workflow_config::AiWorkflowConfig;
use trellis_proto::{ActionGroup, AiActionsConfig, TrellisConfig};

use trellis_proto::config::{AiConfig, AiProvider, ai_endpoint_is_this_machine};

use super::app::App;

/// See the [module docs](self). The default allows nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Settings {
    /// `[ai.actions]`.
    actions: AiActionsConfig,
    /// `[ai.voice]`.
    pub(super) voice: AiVoiceConfig,
    /// `[ai.workflow]`.
    pub(super) workflow: AiWorkflowConfig,
    /// `[ai] idle_minutes`.
    pub(super) idle_minutes: u16,
    /// The file could not be used.
    pub(super) broken: bool,
    /// Web lookups are on (`[ai.web] search`).
    pub(super) web: bool,
    /// A provider that may be asked is on another computer, as the "local" one can be too.
    pub(super) online: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            actions: AiActionsConfig { allow: Vec::new() },
            voice: AiVoiceConfig {
                enabled: false,
                listen: false,
                ..AiVoiceConfig::default()
            },
            workflow: AiWorkflowConfig::default(),
            idle_minutes: AiConfig::default().idle_minutes,
            broken: true,
            web: false,
            online: true,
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
            actions: config.ai.actions,
            voice: config.ai.voice,
            workflow: config.ai.workflow,
            idle_minutes: config.ai.idle_minutes,
            broken: false,
            web: config.ai.web.is_on(),
            online: config.ai.providers.iter().any(|p| *p != AiProvider::Local)
                || !ai_endpoint_is_this_machine(&config.ai.local.endpoint),
        })
    }

    /// Takes only [`Self::idle_minutes`] from the file as it is now.
    pub(super) fn read_idle_minutes(&mut self) {
        self.idle_minutes = Self::read().idle_minutes;
    }

    /// Whether the AI may need the user's connection: to ask about a command or a document, or
    /// for a web lookup.
    pub(super) fn asks(&self) -> bool {
        self.web
            || self.actions.allows(ActionGroup::Terminal)
            || self.actions.allows(ActionGroup::Open)
            || self.actions.allows(ActionGroup::System)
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

    /// What to say of a proposal that went away; `expired` if its time was over. `group` is the one that
    /// has to be allowed for it, if any.
    pub(super) fn why_gone(&self, group: Option<ActionGroup>, expired: bool) -> &'static str {
        if expired {
            "The proposal has expired"
        } else if group.is_none_or(|group| self.actions.allows(group)) {
            "The proposal was withdrawn"
        } else {
            "The proposal was withdrawn: the settings no longer allow it ([ai.actions])"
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
            assert!(on.asks() && on.voice.enabled && on.voice.listen && !on.broken);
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
            assert!(!bad.asks() && !bad.voice.enabled && !bad.voice.listen);
            assert!(bad.why_deaf().is_some_and(|why| why.contains("mistake")));
        }
    }

    #[test]
    fn no_file_means_the_defaults() {
        let none = || Err(io::ErrorKind::NotFound);
        let fresh = from(none(), none());
        assert!(!fresh.broken && fresh.asks(), "about documents");
        for (allow, asks) in [("focus", false), ("open", true), ("terminal", true)] {
            let config = format!("[ai.actions]\nallow = [\"{allow}\"]\n");
            assert_eq!(from(Ok(&config), none()).asks(), asks, "{allow}");
        }
        assert_eq!(fresh.voice, AiVoiceConfig::default());
        let off = from(Ok("[ai.voice]\nlisten = false\n"), none());
        assert!(off.why_deaf().is_some_and(|why| why.contains("turned off")));
    }

    #[test]
    fn a_proposal_that_went_away_has_a_reason() {
        let off = Settings::default();
        let on = Settings {
            actions: AiActionsConfig {
                allow: vec![ActionGroup::Terminal],
            },
            ..Settings::default()
        };
        let (terminal, open) = (ActionGroup::Terminal, ActionGroup::Open);
        assert!(off.why_gone(Some(terminal), true).contains("expired"));
        assert!(off.why_gone(Some(terminal), false).contains("[ai.actions]"));
        assert!(!on.why_gone(Some(terminal), false).contains("[ai.actions]"));
        assert!(on.why_gone(Some(open), false).contains("[ai.actions]"));
        // A workshop step needs none of them.
        assert!(!off.why_gone(None, false).contains("[ai.actions]"));
    }
}
