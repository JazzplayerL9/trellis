//! Speaking replies (`[ai.voice]`), as plain sentences: no Markdown, no code blocks, no link
//! targets, at most [`MAX_SPOKEN_CHARS`]. A new question and closing the panel end it.
//!
//! There are two ways. The built-in voice (`trellis-speak`, [`super::resident`]) gets each
//! sentence as soon as the reply contains it ([`super::sentences`]), so it starts talking while
//! the rest is still being written. A command of the user's own gets the final reply whole:
//! nothing tells the panel when such a command has finished a sentence, and each start may be
//! slow.
//!
//! The command is an argv (no shell). It gets the text as the argument `{text}`, or on stdin
//! when no argument is `{text}`. Its whole process group is stopped, because helpers such as
//! `trellis-say` return at once and play in the background; for the same reason the finished
//! leader stays unreaped until then, which keeps the group's id valid ([`super::group`]).
//!
//! # Research
//! Speech Dispatcher's protocol (SSIP, `text` priority): a new utterance cancels the one being
//! spoken instead of queueing behind it.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use trellis_proto::ai_events::AiEvent;
use trellis_proto::ai_voice_config::{AiVoiceConfig, VOICE_TEXT_PLACEHOLDER};

use super::group::Group;
use super::markdown::{Block, Inline, parse};
use super::resident::{Report, Resident, time_to_say};
use super::sentences::Narrator;

/// Longest utterance, in characters.
pub const MAX_SPOKEN_CHARS: usize = 600;

/// `reply` (cleaned Markdown) as plain sentences to speak; empty if nothing is speakable.
#[must_use]
pub fn spoken_text(reply: &str) -> String {
    let out = speakable_text(reply);
    let cut = cut_at_sentence(&out, MAX_SPOKEN_CHARS);
    // The text may become an argument: never let it look like an option.
    cut.trim_start_matches(|c: char| c == '-' || c.is_whitespace())
        .to_owned()
}

/// `text` (cleaned Markdown) as plain sentences, however long.
pub(super) fn speakable_text(text: &str) -> String {
    let mut out = String::new();
    for block in parse(text) {
        let inlines = match &block {
            Block::Paragraph(text) | Block::Heading(text) | Block::Item { text, .. } => text,
            Block::Code(_) => continue,
        };
        let sentence = speakable(inlines);
        if sentence.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&sentence);
        // Headings and list items rarely end in punctuation; without any, they run together.
        let bare = sentence.trim_end_matches(['"', '\'', ')', '\u{201d}', '\u{2019}']);
        if !bare.ends_with(['.', '!', '?', ':', ';', ',', '\u{2026}']) {
            out.push('.');
        }
    }
    out
}

/// The words of `inlines` without link targets and bare web addresses.
fn speakable(inlines: &[Inline]) -> String {
    let text: String = inlines
        .iter()
        .filter(|i| !i.url)
        .map(|i| i.text.as_str())
        .collect();
    text.split_whitespace()
        .map(|word| if word.contains("://") { "a link" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

/// At most `max` characters of `text`, ending at a sentence if one ends in the second half,
/// else at a word.
pub(super) fn cut_at_sentence(text: &str, max: usize) -> &str {
    let Some((limit, _)) = text.char_indices().nth(max) else {
        return text;
    };
    let head = text.get(..limit).unwrap_or(text);
    let sentence = head
        .char_indices()
        .rev()
        .find(|(i, c)| {
            matches!(c, '.' | '!' | '?')
                && head
                    .get(i + c.len_utf8()..)
                    .is_none_or(|rest| rest.is_empty() || rest.starts_with(' '))
        })
        .map(|(i, c)| i + c.len_utf8())
        .filter(|end| *end >= limit / 2);
    let whole_word = text.get(limit..).is_some_and(|rest| rest.starts_with(' '));
    let end = sentence
        .or_else(|| (!whole_word).then(|| head.rfind(' ')).flatten())
        .unwrap_or(head.len());
    head.get(..end).unwrap_or(head)
}

/// The argv for speaking `text`, and whether the text goes to stdin instead.
fn argv(command: &[String], text: &str, home: Option<&str>) -> Option<(String, Vec<String>, bool)> {
    let (program, args) = command.split_first()?;
    let program = match (program.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{home}/{rest}"),
        _ => program.clone(),
    };
    let on_stdin = !args.iter().any(|a| a == VOICE_TEXT_PLACEHOLDER);
    let args = args
        .iter()
        .map(|a| {
            if a == VOICE_TEXT_PLACEHOLDER {
                text.to_owned()
            } else {
                a.clone()
            }
        })
        .collect();
    Some((program, args, on_stdin))
}

/// Speaks one reply at a time.
#[derive(Debug)]
pub struct Speaker {
    /// The user's own command, and until when it speaks at most: nothing tells when it is done.
    current: Option<(Group, std::process::Child, Instant)>,
    resident: Resident,
    narrator: Narrator,
    /// The rest of this reply is not spoken.
    muted: bool,
}

impl Speaker {
    /// A speaker whose built-in voice is `program`. `report` is told about its problems.
    #[must_use]
    pub fn new(program: PathBuf, report: Report) -> Self {
        Self {
            current: None,
            resident: Resident::new(program, report),
            narrator: Narrator::default(),
            muted: false,
        }
    }

    /// Gets the built-in voice ready if `config` uses it, so it need not load when it is needed.
    ///
    /// # Errors
    /// A sentence if it cannot be started.
    pub fn prepare(&mut self, config: &AiVoiceConfig) -> Result<(), String> {
        if config.enabled && config.is_built_in() {
            self.resident.prepare()
        } else {
            Ok(())
        }
    }

    /// Falls silent; what comes next is a new reply.
    pub fn new_reply(&mut self) {
        self.stop();
        self.narrator = Narrator::default();
        self.muted = false;
    }

    /// Falls silent for the rest of the current reply.
    pub fn mute_reply(&mut self) {
        self.stop();
        self.muted = true;
    }

    /// Takes an event of the running reply and speaks the sentences it completed, with the
    /// built-in voice. If not `audible` they are passed over, never made up for later.
    ///
    /// # Errors
    /// A sentence if the voice cannot be started.
    pub fn hear(
        &mut self,
        config: &AiVoiceConfig,
        event: &AiEvent,
        audible: bool,
    ) -> Result<(), String> {
        let sentences = self.narrator.hear(event);
        if audible && !self.muted && config.enabled && config.is_built_in() {
            for sentence in &sentences {
                self.resident.say(sentence)?;
            }
        }
        Ok(())
    }

    /// Speaks the final `reply` (cleaned Markdown) with the user's own command, if `config` has
    /// one and enables speech, ending any utterance still going.
    ///
    /// # Errors
    /// A sentence if the command cannot be started.
    pub fn say(&mut self, config: &AiVoiceConfig, reply: &str) -> Result<(), String> {
        if self.muted || config.is_built_in() {
            return Ok(());
        }
        self.stop();
        if !config.enabled {
            return Ok(());
        }
        let text = spoken_text(reply);
        if text.is_empty() {
            return Ok(());
        }
        let home = std::env::var("HOME").ok();
        let Some((program, args, on_stdin)) = argv(&config.command, &text, home.as_deref()) else {
            return Ok(());
        };
        let mut command = Command::new(&program);
        command
            .args(args)
            .stdin(if on_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (group, mut child) =
            Group::spawn(&mut command).map_err(|e| format!("cannot speak with {program}: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // At most a few KB, which a pipe always takes without waiting.
            let _ = stdin.write_all(text.as_bytes());
        }
        self.current = Some((group, child, Instant::now() + time_to_say(&text)));
        Ok(())
    }

    /// Speaks a sentence of the panel's own after what was said before, also when the reply is
    /// muted. `text` must never come from the AI.
    ///
    /// # Errors
    /// A sentence if nothing can speak.
    pub fn tell(&mut self, config: &AiVoiceConfig, text: &'static str) -> Result<(), String> {
        if !config.enabled {
            return Ok(());
        }
        if config.is_built_in() {
            return self.resident.say(text);
        }
        let muted = std::mem::replace(&mut self.muted, false);
        let said = self.say(config, text);
        self.muted = muted;
        said
    }

    /// The built-in voice says that everything has been heard.
    pub fn silent(&mut self) {
        self.resident.silent();
    }

    /// Until when it speaks at most; `None` if it is silent. A guess for the user's own command.
    #[must_use]
    pub fn speaks_until(&self) -> Option<Instant> {
        let own = self.current.as_ref().map(|(_, _, until)| *until);
        own.filter(|until| *until > Instant::now())
            .or_else(|| self.resident.speaks_until())
    }

    /// Falls silent, if it was speaking.
    pub fn stop(&mut self) {
        self.resident.stop();
        if let Some((group, mut child, _)) = self.current.take() {
            group.stop(Duration::from_millis(500));
            std::thread::spawn(move || {
                let _ = group.wait(&mut child);
            });
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::super::group::tests::{eventually, running};
    use super::*;
    use std::path::PathBuf;
    use trellis_test_support::install_executable;

    #[test]
    fn markup_code_and_addresses_are_not_read_aloud() {
        assert_eq!(
            spoken_text(
                "# Result\n\nIt is **done**, see [the log](http://x/y) or https://z.\n\n- run `make`\n- wait\n\n```\nrm -rf x\n```\n\n| a |\n\nReady?"
            ),
            "Result. It is done, see the log or a link. run make. wait. Ready?"
        );
        assert_eq!(spoken_text("```\nonly code\n```"), "");
        assert_eq!(spoken_text(""), "");
        assert_eq!(spoken_text("\\--help me"), "help me.");
    }

    #[test]
    fn long_replies_end_at_a_sentence_or_a_word() {
        let sentences = "One short sentence here. ".repeat(60);
        let said = spoken_text(&sentences);
        assert!(said.chars().count() <= MAX_SPOKEN_CHARS);
        assert!(said.chars().count() > MAX_SPOKEN_CHARS - 30);
        assert!(said.ends_with("here."));
        let words = spoken_text(&"wörd ".repeat(400));
        assert!(words.ends_with("wörd") && words.chars().count() <= MAX_SPOKEN_CHARS);
        assert_eq!(cut_at_sentence("Hi. abc def ghi", 11), "Hi. abc def");
        assert_eq!(
            cut_at_sentence("version 1.25 is out now", 14),
            "version 1.25"
        );
        assert_eq!(cut_at_sentence("abcdef", 3), "abc");
        assert_eq!(cut_at_sentence("abc", 3), "abc");
    }

    #[test]
    fn the_text_is_one_argument_or_stdin() {
        let command = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            argv(
                &command(&["~/bin/say", "-v", "{text}"]),
                "a; b $c",
                Some("/home/u")
            ),
            Some((
                "/home/u/bin/say".into(),
                vec!["-v".into(), "a; b $c".into()],
                false
            ))
        );
        assert_eq!(
            argv(&command(&["say", "x{text}"]), "t", None),
            Some(("say".into(), vec!["x{text}".into()], true))
        );
        assert_eq!(argv(&[], "t", None), None);
    }

    struct Helper(PathBuf);

    impl Helper {
        /// A speech helper that, like `trellis-say`, plays in the background and returns. It
        /// appends what it was given to `said` and its player's pid to `pids`.
        fn new(name: &str) -> std::io::Result<Self> {
            let dir =
                std::env::temp_dir().join(format!("trellis-voice-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            let script = format!(
                "#!/bin/sh\ncd '{}'\n[ -n \"$1\" ] && echo \"$1\" >> said || cat >> said\nsleep 60 &\necho $! >> pids\n",
                dir.display()
            );
            install_executable(&dir.join("say"), script.as_bytes())?;
            Ok(Self(dir))
        }

        fn config(&self, args: &[&str]) -> AiVoiceConfig {
            AiVoiceConfig {
                enabled: true,
                command: std::iter::once(self.0.join("say").display().to_string())
                    .chain(args.iter().map(|a| (*a).to_owned()))
                    .collect(),
                ..AiVoiceConfig::default()
            }
        }

        /// A speaker whose built-in voice writes its requests to `asked`.
        fn speaker(&self) -> std::io::Result<Speaker> {
            let script = format!(
                "#!/bin/sh\nexec 3>&1; exec cat >> '{}/asked'\n",
                self.0.display()
            );
            let program = self.0.join("resident");
            install_executable(&program, script.as_bytes())?;
            Ok(Speaker::new(program, std::sync::Arc::new(|_| {})))
        }

        fn lines(&self, file: &str) -> Vec<String> {
            std::fs::read_to_string(self.0.join(file))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn one_utterance_at_a_time_and_stop_ends_the_background_player()
    -> Result<(), Box<dyn std::error::Error>> {
        let helper = Helper::new("one")?;
        let config = helper.config(&["{text}"]);
        let mut speaker = helper.speaker()?;
        speaker.say(&config, "**First** one")?;
        assert!(eventually(|| helper.lines("pids").len() == 1));
        speaker.say(&config, "Second.")?;
        assert!(eventually(|| helper.lines("pids").len() == 2));
        assert_eq!(helper.lines("said"), ["First one.", "Second."]);
        let pids = helper.lines("pids");
        let [first, second] = pids.as_slice() else {
            return Err("two players".into());
        };
        assert!(eventually(|| !running(first)), "the first was ended");
        assert!(running(second), "the second plays");
        speaker.stop();
        assert!(eventually(|| !running(second)));
        Ok(())
    }

    #[test]
    fn stdin_disabled_and_missing_commands() -> Result<(), Box<dyn std::error::Error>> {
        let helper = Helper::new("stdin")?;
        let mut speaker = helper.speaker()?;
        let mut config = helper.config(&[]);
        speaker.say(&config, "Through stdin.")?;
        assert!(eventually(|| helper.lines("pids").len() == 1));
        assert_eq!(helper.lines("said"), ["Through stdin."]);
        config.enabled = false;
        speaker.say(&config, "Not this.")?;
        config.enabled = true;
        speaker.say(&config, "```\nnor this\n```")?;
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(helper.lines("said").len(), 1);
        config.command = vec!["/nonexistent/say".into()];
        assert!(
            speaker
                .say(&config, "x")
                .is_err_and(|e| e.contains("/nonexistent/say"))
        );
        Ok(())
    }

    #[test]
    fn the_built_in_voice_gets_sentences_and_a_command_only_the_reply()
    -> Result<(), Box<dyn std::error::Error>> {
        let helper = Helper::new("which")?;
        let mut speaker = helper.speaker()?;
        let delta = |text: &str| AiEvent::Delta { text: text.into() };
        let own = helper.config(&["{text}"]);
        speaker.prepare(&own)?;
        speaker.hear(&own, &delta("Not this. N"), true)?;

        let built_in = AiVoiceConfig {
            command: Vec::new(),
            ..own
        };
        let off = AiVoiceConfig {
            enabled: false,
            ..built_in.clone()
        };
        speaker.prepare(&off)?;
        speaker.hear(&off, &delta("or this. N"), true)?;
        assert!(!helper.0.join("asked").exists(), "not even started");

        speaker.new_reply();
        speaker.prepare(&built_in)?;
        speaker.hear(&built_in, &delta("Unheard. Hea"), false)?;
        speaker.hear(&built_in, &delta("rd. S"), true)?;
        speaker.say(&built_in, "Unheard. Heard. S")?;
        speaker.stop();
        assert!(eventually(|| helper.lines("asked").len() == 2));
        assert_eq!(
            helper.lines("asked"),
            ["{\"do\":\"say\",\"text\":\"Heard.\"}", "{\"do\":\"stop\"}"]
        );
        assert_eq!(helper.lines("said"), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_muted_reply_stays_silent_until_the_next_one() -> Result<(), Box<dyn std::error::Error>> {
        let helper = Helper::new("mute")?;
        let mut speaker = helper.speaker()?;
        let delta = |text: &str| AiEvent::Delta { text: text.into() };
        let own = helper.config(&["{text}"]);
        let built_in = AiVoiceConfig {
            command: Vec::new(),
            ..own.clone()
        };
        speaker.mute_reply();
        speaker.hear(&built_in, &delta("Press Enter now. N"), true)?;
        speaker.say(&own, "Press Enter now.")?;
        speaker.new_reply();
        speaker.hear(&built_in, &delta("Next. N"), true)?;
        speaker.say(&own, "Next.")?;
        assert!(eventually(|| helper.lines("said") == ["Next."]));
        assert!(eventually(|| !helper.lines("asked").is_empty()));
        assert!(
            helper
                .lines("asked")
                .iter()
                .all(|line| !line.contains("Enter"))
        );
        Ok(())
    }
}
