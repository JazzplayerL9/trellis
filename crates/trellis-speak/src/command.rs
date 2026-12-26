//! `trellis-speak list`, `use`, `set` and the rest: the voices from the command line.
//!
//! Everything but `sample` and `stop` works on files alone, so it needs neither the model nor a
//! running voice; one that is running follows from its next sentence on.

use std::fmt::Write as _;

use clap::Subcommand;
use serde_json::Value;
use trellis_proto::settings_field::{Field, Kind};

use crate::profile::{Profile, field, fields, parse_value};
use crate::store::Store;
use crate::voices::{Origin, Voice};

/// What to do with the voices.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum VoiceCommand {
    /// Show all voices; the one that speaks has a star.
    List,
    /// Speak with this voice from now on. Part of the name is enough.
    Use {
        /// Which voice.
        name: String,
    },
    /// Show how a voice is set up (default: the one that speaks).
    Show {
        /// Which voice.
        name: Option<String>,
    },
    /// Change a value of the voice that speaks, for example: set speed 1.1.
    Set {
        /// Another voice than the one that speaks.
        #[arg(long)]
        voice: Option<String>,
        /// What to change; `show` lists what there is.
        key: String,
        /// The new value.
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Set a voice back to how it came, or one value of it.
    Reset {
        /// Another voice than the one that speaks.
        #[arg(long)]
        voice: Option<String>,
        /// The value; without one, all of them.
        key: Option<String>,
    },
    /// Say a sentence with a voice, without choosing it. Its own sentence if you give none.
    Sample {
        /// Which voice (default: the one that speaks).
        name: Option<String>,
        /// What to say.
        text: Option<String>,
    },
    /// Stop a sample.
    Stop,
    /// Keep the voice that speaks, with your changes, under a name of your own.
    Save {
        /// The new name.
        name: String,
    },
    /// Give one of your own voices another name.
    Rename {
        /// Its name now.
        old: String,
        /// Its new name.
        new: String,
    },
    /// Delete one of your own voices.
    Delete {
        /// Its whole name.
        name: String,
    },
    /// Take the last change back; again for the one before it.
    Undo,
}

/// What came of a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// It is done; this is for the user.
    Say(String),
    /// Speak this with that voice.
    Sample(Box<Profile>, String),
    /// Stop the sample.
    Stop,
}

/// Carries out `command` on the voices in `store`.
///
/// # Errors
/// A sentence for the user.
pub fn run(store: &Store, command: VoiceCommand) -> Result<Outcome, String> {
    let voice = |name: Option<String>| -> Result<Voice, String> {
        let voices = store.voices()?;
        name.map_or_else(|| Ok(voices.active()), |name| voices.find(&name))
    };
    let said = match command {
        VoiceCommand::List => list(store)?,
        VoiceCommand::Use { name } => {
            let voice = voice(Some(name))?;
            store.change(&format!("choosing {}", voice.title()), |v| {
                v.choose(&voice.name)
            })?;
            format!("{} speaks from now on.", voice.title())
        }
        VoiceCommand::Show { name } => show(&voice(name)?),
        VoiceCommand::Set {
            voice: name,
            key,
            value,
        } => {
            let (voice, field) = (voice(name)?, field(&key)?);
            let value = parse_value(field, &value)?;
            let what = format!("{} of {}", field.name, voice.title());
            store.change(&what, |v| v.set(&voice.name, &field.key, value))?;
            let now = store.voices()?.find(&voice.name)?.profile.values();
            format!("{what}: {}", shown(field, now.get(&field.key)))
        }
        VoiceCommand::Reset { voice: name, key } => {
            let voice = voice(name)?;
            let what = match &key {
                Some(key) => format!("{} of {}", field(key)?.name, voice.title()),
                None => voice.title(),
            };
            let reset = format!("resetting {what}");
            store.change(&reset, |v| v.reset(&voice.name, key.as_deref()))?;
            format!("{what} is as it was in the beginning.")
        }
        VoiceCommand::Sample { name, text } => {
            let voice = voice(name)?;
            let text = text.unwrap_or(voice.sample);
            return Ok(Outcome::Sample(Box::new(voice.profile), text));
        }
        VoiceCommand::Stop => return Ok(Outcome::Stop),
        VoiceCommand::Save { name } => {
            let from = voice(None)?;
            store.change(&format!("saving {name}"), |v| v.save_as(&from.name, &name))?;
            format!("Saved as {name}, which speaks from now on.")
        }
        VoiceCommand::Rename { old, new } => {
            let old = voice(Some(old))?;
            store.change(&format!("renaming {}", old.name), |v| {
                v.rename(&old.name, &new)
            })?;
            format!("{} is called {new} now.", old.name)
        }
        VoiceCommand::Delete { name } => {
            // Part of a name is not enough to delete something.
            store.change(&format!("deleting {name}"), |v| v.delete(&name))?;
            format!("{name} is deleted. To take that back: trellis-speak undo")
        }
        VoiceCommand::Undo => format!("Undone: {}.", store.undo()?),
    };
    Ok(Outcome::Say(said))
}

fn list(store: &Store) -> Result<String, String> {
    let voices = store.voices()?;
    let (all, active) = (voices.all(), voices.active().name);
    let widest = all
        .iter()
        .map(|v| v.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for voice in &all {
        let star = if voice.name == active { '*' } else { ' ' };
        let changed = if voice.changed.is_empty() || voice.origin == Origin::Own {
            ""
        } else {
            " (changed)"
        };
        let _ = writeln!(
            out,
            "{star} {:widest$}  {}{changed}",
            voice.name, voice.about
        );
    }
    out.push_str("\nHear one: trellis-speak sample NAME. Choose one: trellis-speak use NAME.");
    Ok(out)
}

fn show(voice: &Voice) -> String {
    let mut out = format!("{}: {}\n", voice.title(), voice.about);
    let values = voice.profile.values();
    let original = voice.original.values();
    for field in fields() {
        let now = shown(field, values.get(&field.key));
        let _ = write!(out, "\n{:9} {now}", field.key);
        if voice.changed.contains(&field.key) {
            let _ = write!(out, "   (was {})", shown(field, original.get(&field.key)));
        }
        let _ = write!(out, "\n          {}{}\n", field.about, limits(field));
    }
    if !voice.style.is_empty() {
        let _ = write!(
            out,
            "\nWay of talking, for the AI if you switch that on in trellis-settings:\n          {}\n",
            voice.style
        );
    }
    out
}

fn limits(field: &Field) -> String {
    match field.kind {
        Kind::Number {
            least: Some(least),
            most: Some(most),
            ..
        } => format!(" From {least} to {most}."),
        _ => String::new(),
    }
}

/// `value` as it can be typed again.
fn shown(field: &Field, value: Option<&Value>) -> String {
    let value = value.unwrap_or(&Value::Null);
    match value {
        Value::String(text) => text.clone(),
        Value::Array(mixed) if field.key == "mix" => {
            let parts: Vec<String> = mixed
                .iter()
                .filter_map(|one| {
                    let voice = one.get("voice")?.as_str()?;
                    Some(format!("{voice}:{}", one.get("amount")?.as_f64()?))
                })
                .collect();
            if parts.is_empty() {
                "none".to_owned()
            } else {
                parts.join(",")
            }
        }
        // Without the ".0" of a whole number.
        Value::Number(n) => n.as_f64().map(|n| n.to_string()).unwrap_or_default(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Places;
    use crate::testing::Dir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_voice_is_chosen_changed_and_put_back() -> TestResult {
        let dir = Dir::new("command")?;
        let store = Store::new(Places::inside(&dir.0));
        let say = |command| match run(&store, command) {
            Ok(Outcome::Say(said)) => Ok(said),
            other => Err(format!("{other:?}")),
        };
        let set = |key: &str, value: &str| VoiceCommand::Set {
            voice: None,
            key: key.into(),
            value: value.into(),
        };
        assert!(say(VoiceCommand::List)?.starts_with("* WarmAssistant "));
        let said = say(VoiceCommand::Use {
            name: "radio".into(),
        })?;
        assert_eq!(said, "Late Night Radio speaks from now on.");
        assert_eq!(say(set("speed", "1.10"))?, "Speed of Late Night Radio: 1.1");
        assert_eq!(
            say(set("mix", "af_sky:0.2"))?,
            "Mix in of Late Night Radio: af_sky:0.2"
        );
        assert!(run(&store, set("speed", "7")).is_err());
        let shown = say(VoiceCommand::Show { name: None })?;
        assert!(shown.contains("speed     1.1   (was 0.95)"), "{shown}");
        assert!(
            shown.contains("mix       af_sky:0.2   (was am_michael:0.3)"),
            "{shown}"
        );
        assert!(shown.contains("From 0.5 to 2."), "{shown}");
        assert!(say(VoiceCommand::List)?.contains("(changed)"));
        say(VoiceCommand::Save {
            name: "Evening".into(),
        })?;
        assert_eq!(store.voices()?.active().name, "Evening");
        assert!(
            run(
                &store,
                VoiceCommand::Delete {
                    name: "even".into()
                }
            )
            .is_err()
        );
        say(VoiceCommand::Rename {
            old: "even".into(),
            new: "Night".into(),
        })?;
        say(VoiceCommand::Reset {
            voice: Some("night".to_owned()),
            key: Some("speed".to_owned()),
        })?;
        assert_eq!(store.voices()?.active().changed, ["mix"]);
        assert_eq!(
            say(VoiceCommand::Undo)?,
            "Undone: resetting Speed of Night."
        );
        say(VoiceCommand::Delete {
            name: "Night".into(),
        })?;
        assert_eq!(say(VoiceCommand::Undo)?, "Undone: deleting Night.");
        assert_eq!(store.voices()?.active().changed, ["mix", "speed"]);
        Ok(())
    }

    #[test]
    fn a_sample_is_the_voices_own_sentence_or_yours_and_chooses_nothing() -> TestResult {
        let dir = Dir::new("command-sample")?;
        let store = Store::new(Places::inside(&dir.0));
        let sample = |text: Option<String>| {
            run(
                &store,
                VoiceCommand::Sample {
                    name: Some("teatime".to_owned()),
                    text,
                },
            )
        };
        let Outcome::Sample(profile, text) = sample(None)? else {
            return Err("a sample".into());
        };
        assert_eq!(profile.voice, "bf_emma");
        assert!(text.starts_with("Oh, that's coming along"));
        let Outcome::Sample(_, text) = sample(Some("Hello.".to_owned()))? else {
            return Err("a sample".into());
        };
        assert_eq!(text, "Hello.");
        assert!(!store.places().voices.exists());
        Ok(())
    }
}
