//! `[ai.voice]`: speaking the AI's replies aloud.
//!
//! ```toml
//! [ai.voice]
//! enabled = true
//! # Without a command the built-in voice (`trellis-speak`) speaks while the reply is written.
//! # A command of your own gets each finished reply instead. The text replaces the argument "{text}"; without one it is written to stdin.
//! command = ["~/.local/bin/trellis-say", "{text}"]
//! ```
//!
//! The command is an argv, never a shell line, so nothing in a reply can be run. A leading `~/`
//! in the program means the home folder.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// The argument the text replaces.
pub const VOICE_TEXT_PLACEHOLDER: &str = "{text}";

/// Most words in the command.
pub const MAX_VOICE_ARGS: usize = 64;

/// Longest word in the command, in bytes.
pub const MAX_VOICE_ARG_BYTES: usize = 4096;

/// Spoken replies (`[ai.voice]`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiVoiceConfig {
    /// Speak replies (default: off).
    pub enabled: bool,
    /// Program and arguments for speaking; empty for the built-in voice. One argument may be exactly `{text}`, which the text replaces;
    /// otherwise the text goes to the program's stdin.
    pub command: Vec<String>,
}

impl AiVoiceConfig {
    /// Whether replies are spoken by `trellis-speak` rather than the user's own command.
    #[must_use]
    pub const fn is_built_in(&self) -> bool {
        self.command.is_empty()
    }

    /// Checks the command.
    ///
    /// # Errors
    /// [`ProtoError::Validation`] if the program is blank,
    /// `{text}` is the program or appears twice, or a word is too long or holds a NUL.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let invalid = |reason: String| {
            Err(ProtoError::Validation {
                field: "ai.voice.command".to_owned(),
                reason,
            })
        };
        let Some(program) = self.command.first() else {
            return Ok(());
        };
        if program.trim().is_empty() {
            return invalid("the program cannot be blank".to_owned());
        }
        if program == VOICE_TEXT_PLACEHOLDER {
            return invalid("the program cannot be the text itself".to_owned());
        }
        if self.command.len() > MAX_VOICE_ARGS {
            return invalid(format!("at most {MAX_VOICE_ARGS} words"));
        }
        if self
            .command
            .iter()
            .any(|word| word.len() > MAX_VOICE_ARG_BYTES || word.contains('\0'))
        {
            return invalid(format!(
                "each word must be at most {MAX_VOICE_ARG_BYTES} bytes without NUL"
            ));
        }
        let places = self
            .command
            .iter()
            .filter(|word| *word == VOICE_TEXT_PLACEHOLDER)
            .count();
        if places > 1 {
            return invalid(format!("use {VOICE_TEXT_PLACEHOLDER} once"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(enabled: bool, command: &[&str]) -> bool {
        AiVoiceConfig {
            enabled,
            command: command.iter().map(|s| (*s).to_owned()).collect(),
        }
        .validate()
        .is_ok()
    }

    #[test]
    fn commands_are_checked() {
        assert!(check(false, &[]), "off with no command is the default");
        assert!(check(true, &[]), "the built-in voice");
        assert!(check(true, &["say", "{text}"]));
        assert!(check(true, &["say", "--stdin"]));
        assert!(!check(false, &[" "]));
        assert!(!check(true, &["{text}"]));
        assert!(!check(true, &["say", "{text}", "{text}"]));
        assert!(!check(true, &["say", "a\0b"]));
        assert!(check(true, &["w"; MAX_VOICE_ARGS]));
        assert!(!check(true, &["w"; MAX_VOICE_ARGS + 1]));
        assert!(!check(true, &["say", &"x".repeat(MAX_VOICE_ARG_BYTES + 1)]));
    }

    #[test]
    fn the_section_parses_inside_the_ai_config() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = crate::TrellisConfig::parse_and_validate(
            "[ai.voice]\nenabled = true\ncommand = [\"say\", \"{text}\"]\n",
        )?;
        assert!(cfg.ai.voice.enabled && !cfg.ai.voice.is_built_in());
        let built_in = crate::TrellisConfig::parse_and_validate("[ai.voice]\nenabled = true\n")?;
        assert!(built_in.ai.voice.is_built_in());
        assert_eq!(cfg.ai.voice.command, ["say", "{text}"]);
        assert!(!crate::TrellisConfig::default().ai.voice.enabled);
        assert!(
            crate::TrellisConfig::parse_and_validate("[ai.voice]\ncommand = [\"\"]\n").is_err(),
            "validated with the rest of the config"
        );
        Ok(())
    }
}
