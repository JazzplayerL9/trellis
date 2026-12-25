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
//! Talking to the AI (push to talk) is on unless `listen = false`; the microphone is open only
//! while the user talks. Recognition runs on this computer:
//!
//! ```toml
//! [ai.voice]
//! engine_command = ["whisper-cli"]
//! model = "~/.local/share/trellis/whisper/ggml-base.en-q5_1.bin"
//! threads = 3
//! language = "en"      # or "auto", with a model that is not ".en"
//! words = ["Trellis", "btop", "conjure"]  # names it would not expect
//! review = false       # true: look at the text before it is sent
//! ```
//!
//! Another engine works if it reads a WAV on stdin and prints the text. With `{model}`,
//! `{threads}`, `{language}` or `{words}` in its arguments the command is run as written; without any,
//! `whisper-cli`'s arguments are added.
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

/// Most names in `words`. Whisper reads at most about 220 tokens of them.
pub const MAX_VOICE_WORDS: usize = 50;

/// Longest name in `words`, in bytes.
pub const MAX_VOICE_WORD_BYTES: usize = 64;

/// Spoken replies (`[ai.voice]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AiVoiceConfig {
    /// Speak replies (default: off).
    pub enabled: bool,
    /// Program and arguments for speaking; empty for the built-in voice. One argument may be exactly `{text}`, which the text replaces;
    /// otherwise the text goes to the program's stdin.
    pub command: Vec<String>,
    /// Let the user talk to the AI (default: on; the microphone opens only for that).
    pub listen: bool,
    /// Program and arguments that turn speech into text.
    pub engine_command: Vec<String>,
    /// The recognition model's file.
    pub model: String,
    /// Processor threads for recognition (1 to 8).
    pub threads: u8,
    /// Language spoken, as a two- or three-letter code, or `auto`.
    pub language: String,
    /// Names and jargon the engine should expect, spelled the way they should come out.
    pub words: Vec<String>,
    /// Show the recognised text before sending it.
    pub review: bool,
}

impl Default for AiVoiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            command: Vec::new(),
            listen: true,
            engine_command: vec!["whisper-cli".to_owned()],
            model: "~/.local/share/trellis/whisper/ggml-base.en-q5_1.bin".to_owned(),
            threads: 3,
            language: "en".to_owned(),
            words: ["Trellis", "btop", "conjure"].map(str::to_owned).to_vec(),
            review: false,
        }
    }
}

/// What a value of `field` is refused for.
fn refuse(field: &str, reason: impl Into<String>) -> ProtoError {
    ProtoError::Validation {
        field: format!("ai.voice.{field}"),
        reason: reason.into(),
    }
}

/// Checks an argv's program, length and words.
fn check_argv(field: &str, argv: &[String]) -> Result<(), ProtoError> {
    if argv.first().is_none_or(|program| program.trim().is_empty()) {
        return Err(refuse(field, "the program cannot be blank"));
    }
    if argv.len() > MAX_VOICE_ARGS {
        return Err(refuse(field, format!("at most {MAX_VOICE_ARGS} words")));
    }
    if argv
        .iter()
        .any(|word| word.len() > MAX_VOICE_ARG_BYTES || word.contains('\0'))
    {
        return Err(refuse(
            field,
            format!("each word must be at most {MAX_VOICE_ARG_BYTES} bytes without NUL"),
        ));
    }
    Ok(())
}

impl AiVoiceConfig {
    /// Whether replies are spoken by `trellis-speak` rather than the user's own command.
    #[must_use]
    pub const fn is_built_in(&self) -> bool {
        self.command.is_empty()
    }

    /// Whether the engine's command says itself where model, threads and language go.
    #[must_use]
    pub fn engine_has_placeholders(&self) -> bool {
        self.engine_command.iter().any(|word| {
            ["{model}", "{threads}", "{language}", "{words}"]
                .iter()
                .any(|place| word.contains(place))
        })
    }

    /// Checks all values.
    ///
    /// # Errors
    /// [`ProtoError::Validation`] if a program is blank, `{text}` is the program or appears
    /// twice, a word is too long or holds a NUL, there is no model, or threads, language or
    /// words are out of range.
    pub fn validate(&self) -> Result<(), ProtoError> {
        if !self.command.is_empty() {
            check_argv("command", &self.command)?;
        }
        if self.command.first().map(String::as_str) == Some(VOICE_TEXT_PLACEHOLDER) {
            return Err(refuse("command", "the program cannot be the text itself"));
        }
        let places = self
            .command
            .iter()
            .filter(|word| *word == VOICE_TEXT_PLACEHOLDER)
            .count();
        if places > 1 {
            return Err(refuse(
                "command",
                format!("use {VOICE_TEXT_PLACEHOLDER} once"),
            ));
        }
        check_argv("engine_command", &self.engine_command)?;
        if self.model.trim().is_empty() || self.model.contains('\0') {
            return Err(refuse("model", "name the model's file"));
        }
        if !(1..=8).contains(&self.threads) {
            return Err(refuse("threads", "use 1 to 8"));
        }
        if self.words.len() > MAX_VOICE_WORDS {
            return Err(refuse("words", format!("at most {MAX_VOICE_WORDS} names")));
        }
        if self.words.iter().any(|word| {
            word.trim().is_empty()
                || word.len() > MAX_VOICE_WORD_BYTES
                || word.chars().any(char::is_control)
        }) {
            return Err(refuse(
                "words",
                format!("each must be 1 to {MAX_VOICE_WORD_BYTES} bytes on one line"),
            ));
        }
        let is_code = (2..=3).contains(&self.language.len())
            && self.language.bytes().all(|b| b.is_ascii_lowercase());
        if !is_code && self.language != "auto" {
            return Err(refuse("language", "use a code such as \"en\", or \"auto\""));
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
            ..AiVoiceConfig::default()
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

    #[test]
    fn listening_has_defaults_and_limits() -> Result<(), Box<dyn std::error::Error>> {
        let voice = |keys: &str| {
            crate::TrellisConfig::parse_and_validate(&format!("[ai.voice]\n{keys}\n"))
                .map(|c| c.ai.voice)
        };
        let default = voice("")?;
        assert!(default.listen && !default.review && !default.engine_has_placeholders());
        assert_eq!(default, AiVoiceConfig::default());
        let own = voice(
            "listen = false\nengine_command = [\"stt\", \"-m{model}\"]\nmodel = \"/m\"\n\
             threads = 8\nlanguage = \"auto\"\nreview = true",
        )?;
        assert!(!own.listen && own.review && own.engine_has_placeholders());
        for bad in [
            "threads = 0",
            "threads = 9",
            "language = \"English\"",
            "language = \"-x\"",
            "language = \"\"",
            "model = \" \"",
            "words = [\" \"]",
            "words = [\"a\\nb\"]",
            "engine_command = []",
            "engine_command = [\" \"]",
            "engine_command = [\"a\\u0000\"]",
            "listening = true",
        ] {
            assert!(voice(bad).is_err(), "{bad}");
        }
        let many = |n: usize| voice(&format!("words = {:?}", vec!["w"; n]));
        assert!(many(MAX_VOICE_WORDS).is_ok() && many(0).is_ok());
        assert!(many(MAX_VOICE_WORDS + 1).is_err());
        Ok(())
    }
}
