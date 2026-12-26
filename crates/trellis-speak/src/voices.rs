//! The user's voices: which one speaks, and what was changed about them.
//!
//! ```toml
//! active = "Evening"
//!
//! [voices.PeppyCheerleader]     # a voice that comes with the program, a little slower
//! speed = 1.1
//!
//! [voices.Evening]              # one of the user's own
//! based_on = "LateNightRadio"
//! pauses = 1.4
//! ```
//!
//! A voice can also have a `style`, a way of talking, and `ai_talks_this_way = true` lets the AI
//! have it; see [`crate::style`]. Both are changed in the settings window only.
//!
//! Only differences are written down. So every value can be set back by leaving it out, and a
//! voice that comes with the program goes on improving with it. Without an `active` voice the one
//! from `say.conf` speaks ([`MY_VOICE`]), as it did before there were profiles, or else the first
//! of [`BUILT_IN`]. `say.conf` itself is never written.
//!
//! [`Voices`] does no I/O; [`crate::store`] does.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::built_in::BUILT_IN;
use crate::profile::{Profile, check, field};
use crate::style::check_note;

/// What the voice from `say.conf` is called.
pub const MY_VOICE: &str = "My voice";

const MY_VOICE_ABOUT: &str = "The voice you set up yourself, in say.conf.";
const MY_VOICE_SAMPLE: &str = "This is your own voice, just the way you set it up. \
Everything is as it was.";

/// Longest name of a voice, in characters.
pub const LONGEST_NAME: usize = 40;

/// Most voices the file may hold.
pub const MOST_VOICES: usize = 200;

/// What the file says about one voice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// The voice that comes with the program it started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    based_on: Option<String>,
    /// Its way of talking, if that is not the original one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    /// The values that differ, by their key in [`Profile`].
    #[serde(flatten)]
    values: BTreeMap<String, Value>,
}

/// The file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Contents {
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    /// Whether the AI talks in the way of the active voice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ai_talks_this_way: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    voices: BTreeMap<String, Entry>,
}

/// Where a voice comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// `say.conf`.
    Mine,
    /// The user made it from another.
    Own,
    /// It comes with the program.
    BuiltIn,
}

/// A voice with everything about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    /// Its name, as in the file.
    pub name: String,
    /// One line about it.
    pub about: String,
    /// Where it comes from.
    pub origin: Origin,
    /// How it sounds.
    pub profile: Profile,
    /// How it sounded before the user changed it; what a reset goes back to.
    pub original: Profile,
    /// The keys of the values that differ from that.
    pub changed: Vec<String>,
    /// Its way of talking, or nothing; see [`crate::style`].
    pub style: String,
    /// Whether the user changed that.
    pub style_changed: bool,
    /// What it says when it is tried out.
    pub sample: String,
}

impl Voice {
    /// The name with its words apart: `PeppyCheerleader` as "Peppy Cheerleader".
    #[must_use]
    pub fn title(&self) -> String {
        if self.origin == Origin::BuiltIn {
            title(&self.name)
        } else {
            self.name.clone()
        }
    }
}

fn title(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut after_small = false;
    for letter in name.chars() {
        if letter.is_uppercase() && after_small {
            out.push(' ');
        }
        after_small = letter.is_lowercase();
        out.push(letter);
    }
    out
}

/// `name` as it is compared: "peppy cheerleader" is `PeppyCheerleader`.
fn plain(name: &str) -> String {
    let letters = name.chars().filter(|c| !matches!(c, ' ' | '-' | '_'));
    letters.flat_map(char::to_lowercase).collect()
}

/// The voices there are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Voices {
    contents: Contents,
    /// The voice of `say.conf`, if there is one.
    mine: Option<Profile>,
}

impl Voices {
    /// Reads the file's `text` (empty if there is none) and checks all of it. `mine` is the voice
    /// of `say.conf`.
    ///
    /// # Errors
    /// What is wrong with it, in a sentence.
    pub fn parse(text: &str, mine: Option<Profile>) -> Result<Self, String> {
        let contents: Contents = toml::from_str(text).map_err(|e| e.to_string())?;
        if contents.voices.len() > MOST_VOICES {
            return Err(format!("There are more than {MOST_VOICES} voices."));
        }
        let voices = Self { contents, mine };
        for (name, entry) in &voices.contents.voices {
            let inside = |why: String| format!("In the voice \"{name}\": {why}");
            // Without `say.conf`, changes to its voice wait for it to come back.
            let known = is_built_in(name) || name == MY_VOICE;
            if !known {
                voices.check_name(name, Some(name)).map_err(inside)?;
            } else if entry.based_on.is_some() {
                return Err(inside("it cannot be based on another.".to_owned()));
            }
            if let Some(base) = &entry.based_on
                && !is_built_in(base)
            {
                return Err(inside(format!(
                    "there is no \"{base}\" it could be based on."
                )));
            }
            check_note(entry.style.as_deref().unwrap_or_default()).map_err(inside)?;
            let original = voices.original(name).unwrap_or_default();
            merge(&original, &entry.values).map_err(inside)?;
        }
        if let Some(active) = &voices.contents.active
            && active != MY_VOICE
            && voices.get(active).is_none()
        {
            return Err(format!("There is no voice called \"{active}\"."));
        }
        Ok(voices)
    }

    /// The file's text.
    ///
    /// # Errors
    /// A sentence if a value cannot be written as TOML.
    pub fn to_text(&self) -> Result<String, String> {
        toml::to_string(&self.contents).map_err(|e| e.to_string())
    }

    /// The values `name` starts from.
    fn original(&self, name: &str) -> Option<Profile> {
        if name == MY_VOICE {
            return self.mine.clone();
        }
        let entry = self.contents.voices.get(name);
        let base = entry.and_then(|e| e.based_on.as_deref()).unwrap_or(name);
        let built_in = BUILT_IN.iter().find(|one| one.name == base);
        built_in
            .map(super::built_in::BuiltIn::profile)
            .or_else(|| entry.map(|_| Profile::default()))
    }

    /// The voice called exactly `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Voice> {
        let original = self.original(name)?;
        let entry = self.contents.voices.get(name);
        let values = entry.map(|e| e.values.clone()).unwrap_or_default();
        let origin = match name {
            MY_VOICE => Origin::Mine,
            _ if is_built_in(name) => Origin::BuiltIn,
            _ => Origin::Own,
        };
        let base = entry.and_then(|e| e.based_on.as_deref()).unwrap_or(name);
        let built_in = BUILT_IN.iter().find(|one| one.name == base);
        let about = match (origin, built_in) {
            (Origin::Mine, _) => MY_VOICE_ABOUT.to_owned(),
            (Origin::Own, Some(from)) => format!("Yours, made from {}.", title(from.name)),
            (_, Some(one)) => one.about.to_owned(),
            (_, None) => "Yours.".to_owned(),
        };
        Some(Voice {
            name: name.to_owned(),
            about,
            origin,
            // Checked when it was read or changed.
            profile: merge(&original, &values).unwrap_or_else(|_| original.clone()),
            original,
            changed: values.into_keys().collect(),
            style: entry
                .and_then(|e| e.style.clone())
                .unwrap_or_else(|| built_in.map_or("", |one| one.style).to_owned()),
            style_changed: entry.is_some_and(|e| e.style.is_some()),
            sample: built_in
                .map_or(MY_VOICE_SAMPLE, |one| one.sample)
                .to_owned(),
        })
    }

    /// All of them: the one from `say.conf`, the user's own, then those of the program.
    #[must_use]
    pub fn all(&self) -> Vec<Voice> {
        let own = self.contents.voices.keys().map(String::as_str);
        let own = own.filter(|name| *name != MY_VOICE && !is_built_in(name));
        std::iter::once(MY_VOICE)
            .chain(own)
            .chain(BUILT_IN.iter().map(|one| one.name))
            .filter_map(|name| self.get(name))
            .collect()
    }

    /// The one that speaks.
    #[must_use]
    pub fn active(&self) -> Voice {
        let chosen = self.contents.active.as_deref();
        let names = chosen
            .into_iter()
            .chain([MY_VOICE])
            .chain(BUILT_IN.iter().map(|one| one.name));
        let mut found = names.filter_map(|name| self.get(name));
        // `BUILT_IN` is not empty, so there is always one.
        found.next().unwrap_or_else(|| Voice {
            name: MY_VOICE.to_owned(),
            about: MY_VOICE_ABOUT.to_owned(),
            origin: Origin::Mine,
            profile: Profile::default(),
            original: Profile::default(),
            changed: Vec::new(),
            style: String::new(),
            style_changed: false,
            sample: MY_VOICE_SAMPLE.to_owned(),
        })
    }

    /// The voice someone means by `text`: its name in any spelling, or a part that fits only one.
    ///
    /// # Errors
    /// A sentence that lists what there is.
    pub fn find(&self, text: &str) -> Result<Voice, String> {
        let (all, wanted) = (self.all(), plain(text));
        if let Some(same) = all.iter().find(|voice| plain(&voice.name) == wanted) {
            return Ok(same.clone());
        }
        let part = |voice: &&Voice| !wanted.is_empty() && plain(&voice.name).contains(&wanted);
        let fitting: Vec<&Voice> = all.iter().filter(part).collect();
        if let [one] = fitting.as_slice() {
            return Ok((*one).clone());
        }
        let names = |voices: &mut dyn Iterator<Item = &Voice>| {
            voices
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        Err(if fitting.is_empty() {
            format!(
                "There is no voice \"{text}\". There is: {}.",
                names(&mut all.iter())
            )
        } else {
            format!(
                "\"{text}\" fits several: {}.",
                names(&mut fitting.into_iter())
            )
        })
    }

    /// Makes `name` the voice that speaks.
    ///
    /// # Errors
    /// A sentence if there is no such voice.
    pub fn choose(&mut self, name: &str) -> Result<(), String> {
        self.known(name)?;
        self.contents.active = Some(name.to_owned());
        Ok(())
    }

    fn known(&self, name: &str) -> Result<Voice, String> {
        self.get(name)
            .ok_or_else(|| format!("There is no voice called \"{name}\"."))
    }

    /// Changes one value of `name`.
    ///
    /// # Errors
    /// A sentence if there is no such voice or value, or it is out of range.
    pub fn set(&mut self, name: &str, key: &str, value: Value) -> Result<(), String> {
        let voice = self.known(name)?;
        let key = field(key)?.key.clone();
        let mut values = self
            .contents
            .voices
            .get(name)
            .map(|e| e.values.clone())
            .unwrap_or_default();
        values.insert(key.clone(), value);
        let now = merge(&voice.original, &values)?.values();
        // As the profile writes it, so that 1 and 1.0 are the same.
        match now.get(&key) {
            Some(new) if voice.original.values().get(&key) != Some(new) => {
                values.insert(key, new.clone());
            }
            _ => {
                values.remove(&key);
            }
        }
        self.put(name, values);
        Ok(())
    }

    /// Sets one value of `name` back to what it was, or all of them.
    ///
    /// # Errors
    /// A sentence if there is no such voice or value.
    pub fn reset(&mut self, name: &str, key: Option<&str>) -> Result<(), String> {
        self.known(name)?;
        let mut values = BTreeMap::new();
        if let (Some(key), Some(entry)) = (key, self.contents.voices.get(name)) {
            values.clone_from(&entry.values);
            values.remove(&field(key)?.key);
        } else if let Some(key) = key {
            field(key)?;
        } else if let Some(entry) = self.contents.voices.get_mut(name) {
            entry.style = None;
        }
        self.put(name, values);
        Ok(())
    }

    /// Writes down the differences of `name`; none are no entry, except for the user's own.
    fn put(&mut self, name: &str, values: BTreeMap<String, Value>) {
        let entry = self.contents.voices.entry(name.to_owned()).or_default();
        entry.values = values;
        self.tidy(name);
    }

    /// Leaves out an entry that says nothing.
    fn tidy(&mut self, name: &str) {
        let empty = |entry: &Entry| entry.values.is_empty() && entry.style.is_none();
        if (name == MY_VOICE || is_built_in(name))
            && self.contents.voices.get(name).is_some_and(empty)
        {
            self.contents.voices.remove(name);
        }
    }

    /// Whether the user lets the AI talk in the way of the voice that speaks.
    #[must_use]
    pub const fn ai_talks_this_way(&self) -> bool {
        self.contents.ai_talks_this_way
    }

    /// Lets the AI talk in the way of the voice that speaks, or no longer.
    pub const fn let_ai_talk(&mut self, on: bool) {
        self.contents.ai_talks_this_way = on;
    }

    /// Gives `name` a way of talking the user typed; empty is none.
    ///
    /// # Errors
    /// A sentence if there is no such voice, or the note cannot be used.
    pub fn set_style(&mut self, name: &str, note: &str) -> Result<(), String> {
        self.known(name)?;
        check_note(note)?;
        self.reset_style(name)?;
        if self.known(name)?.style != note {
            let entry = self.contents.voices.entry(name.to_owned()).or_default();
            entry.style = Some(note.to_owned());
        }
        Ok(())
    }

    /// Gives `name` its original way of talking back.
    ///
    /// # Errors
    /// A sentence if there is no such voice.
    pub fn reset_style(&mut self, name: &str) -> Result<(), String> {
        self.known(name)?;
        if let Some(entry) = self.contents.voices.get_mut(name) {
            entry.style = None;
        }
        self.tidy(name);
        Ok(())
    }

    /// Keeps `from` under a new name, and chooses it. Changes to a voice that comes with the
    /// program move over to the new one; the old one is then as it came.
    ///
    /// # Errors
    /// A sentence if the name cannot be used.
    pub fn save_as(&mut self, from: &str, new: &str) -> Result<(), String> {
        let voice = self.known(from)?;
        let new = new.trim();
        self.check_name(new, None)?;
        if self.contents.voices.len() >= MOST_VOICES {
            return Err(format!("There can be at most {MOST_VOICES} voices."));
        }
        let kept = self.contents.voices.get(from).cloned().unwrap_or_default();
        let entry = match voice.origin {
            Origin::BuiltIn => {
                self.contents.voices.remove(from);
                Entry {
                    based_on: Some(from.to_owned()),
                    ..kept
                }
            }
            Origin::Own => kept,
            Origin::Mine => {
                // All of it: what is in `say.conf` may change later.
                let plain = Profile::default().values();
                let differs = |(key, value): &(String, Value)| plain.get(key) != Some(value);
                let values = voice.profile.values().into_iter().filter(differs).collect();
                merge(&Profile::default(), &values)?;
                Entry {
                    based_on: None,
                    style: kept.style,
                    values,
                }
            }
        };
        self.contents.voices.insert(new.to_owned(), entry);
        self.contents.active = Some(new.to_owned());
        Ok(())
    }

    /// Gives one of the user's own voices another name.
    ///
    /// # Errors
    /// A sentence if it is not one of those, or the name cannot be used.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = new.trim();
        self.own(old, "renamed")?;
        self.check_name(new, Some(old))?;
        if let Some(entry) = self.contents.voices.remove(old) {
            self.contents.voices.insert(new.to_owned(), entry);
        }
        if self.contents.active.as_deref() == Some(old) {
            self.contents.active = Some(new.to_owned());
        }
        Ok(())
    }

    /// Deletes one of the user's own voices. If it was speaking, the one it was made from does.
    ///
    /// # Errors
    /// A sentence if it is not one of those.
    pub fn delete(&mut self, name: &str) -> Result<(), String> {
        self.own(name, "deleted")?;
        let gone = self.contents.voices.remove(name);
        if self.contents.active.as_deref() == Some(name) {
            self.contents.active = gone.and_then(|entry| entry.based_on);
        }
        Ok(())
    }

    fn own(&self, name: &str, done: &str) -> Result<(), String> {
        match self.known(name)?.origin {
            Origin::Own => Ok(()),
            Origin::Mine => Err(format!(
                "\"{MY_VOICE}\" is in say.conf and cannot be {done} here."
            )),
            Origin::BuiltIn => Err(format!(
                "{} comes with the program and cannot be {done}. Save it under a name of your own.",
                title(name)
            )),
        }
    }

    /// Whether `name` can be a voice of the user's own. `but` is allowed to have it already.
    fn check_name(&self, name: &str, but: Option<&str>) -> Result<(), String> {
        let length = name.chars().count();
        if name != name.trim() || !(1..=LONGEST_NAME).contains(&length) {
            return Err(format!("A name has 1 to {LONGEST_NAME} characters."));
        }
        if name.chars().any(char::is_control) || plain(name).is_empty() {
            return Err("That name has characters that cannot be read.".to_owned());
        }
        // With "My voice" even if there is none now.
        let taken = self
            .contents
            .voices
            .keys()
            .map(String::as_str)
            .chain([MY_VOICE]);
        let mut taken = taken.chain(BUILT_IN.iter().map(|one| one.name));
        let same = |other: &str| Some(other) != but && plain(other) == plain(name);
        if taken.any(same) {
            return Err(format!("There is a voice called \"{name}\" already."));
        }
        Ok(())
    }
}

fn is_built_in(name: &str) -> bool {
    BUILT_IN.iter().any(|one| one.name == name)
}

/// `base` with `values` in place of its own. Only those are checked: `say.conf` allows more.
fn merge(base: &Profile, values: &BTreeMap<String, Value>) -> Result<Profile, String> {
    let mut all = base.values();
    for (key, value) in values {
        let key = field(key)?.key.clone();
        all.insert(key, value.clone());
    }
    let profile: Profile = serde_json::from_value(Value::Object(all)).map_err(|e| {
        let keys: Vec<&str> = values.keys().map(String::as_str).collect();
        format!("{e} (in {}).", keys.join(", "))
    })?;
    for key in values.keys() {
        check(&profile, key)?;
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Mix;

    fn mine() -> Profile {
        Profile {
            voice: "af_bella".into(),
            speed: 2.7,
            ..Profile::default()
        }
    }

    fn read(text: &str) -> Result<Voices, String> {
        Voices::parse(text, None)
    }

    #[test]
    fn say_conf_speaks_until_a_voice_is_chosen() -> Result<(), String> {
        let mut voices = Voices::parse("", Some(mine()))?;
        let active = voices.active();
        assert_eq!(
            (active.name.as_str(), active.origin),
            (MY_VOICE, Origin::Mine)
        );
        assert_eq!(active.profile, mine(), "even what the page would not allow");
        assert_eq!(
            voices.all().first().map(|v| v.name.clone()),
            Some(MY_VOICE.into())
        );
        voices.choose("LateNightRadio")?;
        assert_eq!(voices.active().name, "LateNightRadio");
        voices.choose(MY_VOICE)?;
        assert_eq!(voices.active().profile, mine());
        // Nobody has set up anything: the first of the program's.
        let fresh = read("")?;
        assert_eq!(fresh.active().name, "WarmAssistant");
        assert!(fresh.all().iter().all(|v| v.origin == Origin::BuiltIn));
        // The file outlives say.conf.
        assert_eq!(
            read("active = \"My voice\"")?.active().name,
            "WarmAssistant"
        );
        Ok(())
    }

    #[test]
    fn only_differences_are_written_and_can_be_taken_back() -> Result<(), String> {
        let mut voices = read("")?;
        voices.set("PeppyCheerleader", "speed", 1.1.into())?;
        voices.set("PeppyCheerleader", "accent", "british".into())?;
        let text = voices.to_text()?;
        assert_eq!(
            text,
            "[voices.PeppyCheerleader]\naccent = \"british\"\nspeed = 1.1\n"
        );
        assert_eq!(read(&text)?, voices);
        let voice = voices.get("PeppyCheerleader").ok_or("gone")?;
        assert_eq!(voice.changed, ["accent", "speed"]);
        assert!((voice.profile.speed - 1.1).abs() < 1e-9 && voice.profile.mix.len() == 2);
        // As it came is no difference.
        voices.set("PeppyCheerleader", "speed", 1.2.into())?;
        assert_eq!(
            voices.get("PeppyCheerleader").ok_or("gone")?.changed,
            ["accent"]
        );
        voices.reset("PeppyCheerleader", Some("accent"))?;
        assert_eq!(voices.to_text()?, "");
        voices.set("PeppyCheerleader", "pauses", 2.into())?;
        voices.set("PeppyCheerleader", "mix", serde_json::json!([]))?;
        voices.reset("PeppyCheerleader", None)?;
        assert_eq!(voices, read("")?);
        assert!(voices.reset("PeppyCheerleader", Some("pitch")).is_err());
        Ok(())
    }

    #[test]
    fn my_voice_can_be_adjusted_without_touching_say_conf() -> Result<(), String> {
        let mut voices = Voices::parse("", Some(mine()))?;
        voices.set(MY_VOICE, "pauses", 0.5.into())?;
        let now = voices.active();
        assert!((now.profile.pauses - 0.5).abs() < 1e-9);
        assert!(
            (now.profile.speed - 2.7).abs() < 1e-9,
            "say.conf's own is not checked"
        );
        assert_eq!(now.original, mine());
        // A copy keeps everything, whatever say.conf says later.
        assert!(
            voices.save_as(MY_VOICE, "Copy").is_err(),
            "the page's limits hold for it"
        );
        voices.set(MY_VOICE, "speed", 1.5.into())?;
        voices.save_as(MY_VOICE, "Copy")?;
        let copy = Voices::parse(&voices.to_text()?, None)?.active();
        assert_eq!(
            (copy.name.as_str(), copy.profile.voice.as_str()),
            ("Copy", "af_bella")
        );
        assert!((copy.profile.speed - 1.5).abs() < 1e-9);
        Ok(())
    }

    #[test]
    fn a_voice_is_saved_renamed_and_deleted() -> Result<(), String> {
        let mut voices = read("")?;
        voices.set("LateNightRadio", "pauses", 1.5.into())?;
        voices.save_as("LateNightRadio", " Evening ")?;
        let own = voices.active();
        assert_eq!((own.name.as_str(), own.origin), ("Evening", Origin::Own));
        assert_eq!(own.about, "Yours, made from Late Night Radio.");
        assert_eq!(own.changed, ["pauses"]);
        let old = voices.get("LateNightRadio").ok_or("gone")?;
        assert!(old.changed.is_empty(), "as it came again");
        assert_eq!(own.original, old.profile);

        voices.save_as("Evening", "Second")?;
        assert_eq!(
            voices.get("Second").map(|v| v.profile),
            voices.get("Evening").map(|v| v.profile)
        );
        for bad in [
            "",
            "  ",
            "evening",
            "Late Night Radio",
            "my voice",
            "a\nb",
            "-",
        ] {
            assert!(voices.save_as("Second", bad).is_err(), "{bad:?}");
            assert!(voices.rename("Second", bad).is_err(), "{bad:?}");
        }
        assert!(
            voices
                .rename("Second", &"x".repeat(LONGEST_NAME + 1))
                .is_err()
        );
        voices.rename("Second", "second")?;
        voices.rename("second", &"x".repeat(LONGEST_NAME))?;
        assert_eq!(voices.active().name.len(), LONGEST_NAME);
        voices.choose("Evening")?;
        voices.delete("Evening")?;
        assert_eq!(voices.active().name, "LateNightRadio");
        assert!(
            voices
                .delete("LateNightRadio")
                .is_err_and(|e| e.contains("comes with"))
        );
        assert!(voices.rename("TeatimeBrit", "Tea").is_err());
        assert_eq!(read(&voices.to_text()?)?, voices);
        Ok(())
    }

    #[test]
    fn a_way_of_talking_is_kept_with_its_voice() -> Result<(), String> {
        let mut voices = read("")?;
        let came = voices.get("TeatimeBrit").ok_or("gone")?.style;
        voices.set_style("TeatimeBrit", "Calm.")?;
        assert_eq!(
            voices.to_text()?,
            "[voices.TeatimeBrit]\nstyle = \"Calm.\"\n"
        );
        // Changing a value leaves it alone, and so does setting that back.
        voices.set("TeatimeBrit", "speed", 1.5.into())?;
        voices.reset("TeatimeBrit", Some("speed"))?;
        voices.save_as("TeatimeBrit", "Mine")?;
        assert_eq!(voices.active().style, "Calm.");
        assert_eq!(voices.get("TeatimeBrit").ok_or("gone")?.style, came);
        voices.reset("Mine", None)?;
        assert_eq!(voices.active().style, came);
        voices.set_style("TeatimeBrit", &came)?;
        assert!(!voices.get("TeatimeBrit").ok_or("gone")?.style_changed);
        assert!(voices.set_style("TeatimeBrit", "a\nb").is_err());
        // The switch belongs to no voice.
        voices.let_ai_talk(true);
        assert!(read(&voices.to_text()?)?.ai_talks_this_way());
        Ok(())
    }

    #[test]
    fn a_voice_is_found_by_what_people_type() -> Result<(), String> {
        let voices = read("[voices.Evening]\nbased_on = \"TeatimeBrit\"\n")?;
        for (typed, name) in [
            ("PeppyCheerleader", "PeppyCheerleader"),
            ("peppy cheerleader", "PeppyCheerleader"),
            ("cheer", "PeppyCheerleader"),
            ("warm-assistant", "WarmAssistant"),
            ("evening", "Evening"),
        ] {
            assert_eq!(voices.find(typed)?.name, name);
        }
        assert!(
            voices
                .find("narrator")
                .is_err_and(|e| e.contains("CrispNarrator, CrispNarratorMale"))
        );
        assert!(
            voices
                .find("bob")
                .is_err_and(|e| e.contains("Evening, WarmAssistant"))
        );
        assert!(voices.find("").is_err());
        assert_eq!(voices.find("lab")?.title(), "Dry Lab Computer");
        Ok(())
    }

    #[test]
    fn a_file_with_mistakes_is_refused_as_a_whole() {
        for (bad, says) in [
            ("active = \"Nobody\"", "Nobody"),
            ("colour = 1", "colour"),
            ("[voices.TeatimeBrit]\nspeed = 9", "Speed goes from"),
            ("[voices.TeatimeBrit]\nspeed = nan", "TeatimeBrit"),
            ("[voices.TeatimeBrit]\nspeed = \"fast\"", "speed"),
            ("[voices.TeatimeBrit]\npitch = 1", "pitch"),
            ("[voices.TeatimeBrit]\nbased_on = \"BritishMate\"", "based"),
            ("[voices.Own]\nbased_on = \"Nobody\"", "Nobody"),
            ("[voices.Own]\nvoice = \"af_nobody\"", "af_nobody"),
            ("[voices.\"teatime brit\"]\nspeed = 1", "already"),
            ("[voices.Own]\n[voices.own]\n", "already"),
            ("[[[", ""),
        ] {
            let result = read(bad);
            assert!(
                result.as_ref().is_err_and(|e| e.contains(says)),
                "{bad}: {result:?}"
            );
        }
        let good = "[voices.Own]\nmix = [{ voice = \"af_sky\", amount = 0.25 }]\nspeed = 1\n";
        let own = read(good).map(|v| v.get("Own"));
        let own = own.ok().flatten().map(|v| v.profile);
        assert_eq!(own.map(|p| p.mix), Some(vec![Mix::new("af_sky", 0.25)]));
    }
}
