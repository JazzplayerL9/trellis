//! The voice page: what it does. How it looks is in `view`.
//!
//! # What a click leads to
//! | the user | the page |
//! | :-- | :-- |
//! | clicks a voice | chooses it, saves that, lets it say its sentence |
//! | changes a value | saves it, lets the voice be heard with it |
//! | presses Test, or Enter in the box | says the text in the box |
//! | presses it again, or Esc | silence |
//! | presses Undo | takes the last change back, whatever program made it |
//!
//! The box holds the sentence of the voice until the user types one of their own, which then stays.
//! That text goes to the voice and nowhere else; it is not saved.

pub mod fetch;
pub mod talk;
mod view;

use egui::Ui;
use serde_json::Value;
use trellis_proto::speech::{SpeechEvent, SpeechRequest};
use trellis_speak::profile::{Profile, field};
use trellis_speak::store::{Stamp, Store, stamp};
use trellis_speak::voices::{Voice, Voices};

use crate::page::Page;
use fetch::Fetch;
use talk::Speaker;

/// A message to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// What there is to say.
    pub text: String,
    /// Whether something did not work.
    pub bad: bool,
}

/// What the name being typed is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    /// A new voice.
    Save,
    /// The voice there is.
    Rename,
}

/// What the page needs to know about the computer.
pub struct Outside {
    /// Speaks.
    pub speaker: Box<dyn Speaker>,
    /// Downloads.
    pub fetch: Fetch,
    /// Whether the speech model is there.
    pub have_files: Box<dyn Fn() -> bool>,
}

impl std::fmt::Debug for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outside")
            .field("fetch", &self.fetch)
            .finish_non_exhaustive()
    }
}

/// The page.
#[derive(Debug)]
pub struct VoicePage {
    store: Store,
    outside: Outside,
    /// The voices, as last read.
    voices: Voices,
    /// The one that speaks.
    active: Voice,
    /// What is wrong with the voices file.
    broken: Option<String>,
    /// When the files were changed that `voices` was read from.
    seen: [Stamp; 2],
    have_files: bool,
    /// The text in the box, and whether the user wrote it.
    text: String,
    typed: bool,
    /// The sample being spoken, and its text.
    speaking: Option<(u32, String)>,
    last_id: u32,
    /// A value being moved, not saved yet.
    moving: Option<(String, Value)>,
    naming: Option<(Naming, String)>,
    /// A way of talking being typed, not saved yet, and the voice it is for.
    note: Option<(String, String)>,
    notice: Option<Notice>,
    undo: Option<String>,
}

impl VoicePage {
    /// The page for the voices in `store`.
    #[must_use]
    pub fn new(store: Store, outside: Outside) -> Self {
        let voices = Voices::default();
        let mut page = Self {
            store,
            outside,
            active: voices.active(),
            voices,
            broken: None,
            seen: [None; 2],
            have_files: false,
            text: String::new(),
            typed: false,
            speaking: None,
            last_id: 0,
            moving: None,
            naming: None,
            note: None,
            notice: None,
            undo: None,
        };
        page.read();
        page.have_files = (page.outside.have_files)();
        if page.have_files {
            // So that the first click is heard sooner. If it fails, that click says so.
            let _ = page.outside.speaker.prepare();
        }
        page
    }

    /// Reads the files again.
    fn read(&mut self) {
        // Before reading: a change in between is then seen as one next time.
        self.seen = self.stamps();
        match self.store.voices() {
            Ok(voices) => {
                self.voices = voices;
                self.broken = None;
            }
            Err(why) => self.broken = Some(why),
        }
        self.active = self.voices.active();
        self.undo = self.store.last_change();
        if !self.typed {
            self.text.clone_from(&self.active.sample);
        }
    }

    fn stamps(&self) -> [Stamp; 2] {
        let places = self.store.places();
        [
            stamp(&places.voices),
            stamp(&places.cadenzia.join("say.conf")),
        ]
    }

    /// How the voice sounds with the values on the page, saved or not.
    #[must_use]
    pub fn profile(&self) -> Profile {
        if let Some((key, value)) = &self.moving {
            let mut voices = self.voices.clone();
            if voices.set(&self.active.name, key, value.clone()).is_ok()
                && let Some(voice) = voices.get(&self.active.name)
            {
                return voice.profile;
            }
        }
        self.active.profile.clone()
    }

    fn tell(&mut self, text: impl Into<String>, bad: bool) {
        let text = text.into();
        self.notice = Some(Notice { text, bad });
    }

    /// Makes a change, called `what`; `false` if it could not be made, which the user is told.
    fn change(&mut self, what: &str, edit: impl FnOnce(&mut Voices) -> Result<(), String>) -> bool {
        self.moving = None;
        let changed = self.store.change(what, edit);
        self.read();
        match changed {
            Ok(()) => {
                self.notice = None;
                true
            }
            Err(why) => {
                self.tell(why, true);
                false
            }
        }
    }

    /// Chooses the voice called `name` and lets it be heard.
    pub fn choose(&mut self, name: &str) {
        self.save_note();
        let title = self
            .voices
            .get(name)
            .map_or_else(|| name.to_owned(), |v| v.title());
        self.naming = None;
        if self.change(&format!("choosing {title}"), |v| v.choose(name)) {
            self.speak();
        }
    }

    /// Lets the AI talk in the way of the voice, or no longer.
    pub fn let_ai_talk(&mut self, on: bool) {
        let what = "whether the AI talks this way, too";
        self.change(what, |v| {
            v.let_ai_talk(on);
            Ok(())
        });
    }

    /// Saves the way of talking that was typed, for the voice it was typed for.
    pub fn save_note(&mut self) {
        if let Some((name, note)) = self.note.take()
            && self
                .voices
                .get(&name)
                .is_some_and(|v| v.style != note.trim())
        {
            self.change(&format!("the way of talking of {name}"), |v| {
                v.set_style(&name, note.trim())
            });
        }
    }

    /// Gives the voice its original way of talking back.
    pub fn reset_note(&mut self) {
        self.note = None;
        let name = self.active.name.clone();
        self.change(&format!("resetting the way of talking of {name}"), |v| {
            v.reset_style(&name)
        });
    }

    /// Shows a value that is still being moved.
    pub fn moved(&mut self, key: &str, value: Value) {
        self.moving = Some((key.to_owned(), value));
    }

    /// Changes a value of the voice and lets it be heard.
    pub fn set(&mut self, key: &str, value: Value) {
        let what = self.name_of(key);
        let name = self.active.name.clone();
        if self.change(&what, |v| v.set(&name, key, value)) {
            self.speak();
        }
    }

    /// Sets a value back, or all of them, and lets the voice be heard.
    pub fn reset(&mut self, key: Option<&str>) {
        let what = key.map_or_else(|| self.active.title(), |key| self.name_of(key));
        let name = self.active.name.clone();
        if self.change(&format!("resetting {what}"), |v| v.reset(&name, key)) {
            self.speak();
        }
    }

    fn name_of(&self, key: &str) -> String {
        let name = field(key).map_or(key, |field| field.name.as_str());
        format!("{name} of {}", self.active.title())
    }

    /// Asks for a name; for a new one, nothing is suggested.
    pub fn ask_name(&mut self, naming: Naming) {
        self.save_note();
        let name = match naming {
            Naming::Save => String::new(),
            Naming::Rename => self.active.name.clone(),
        };
        self.naming = Some((naming, name));
    }

    /// Uses the name that was typed. If it cannot be used, it can be typed again.
    pub fn named(&mut self) {
        let Some((naming, name)) = self.naming.clone() else {
            return;
        };
        let old = self.active.name.clone();
        let done = match naming {
            Naming::Save => self.change(&format!("saving {}", name.trim()), |v| {
                v.save_as(&old, &name)
            }),
            Naming::Rename => self.change(&format!("renaming {old}"), |v| v.rename(&old, &name)),
        };
        if done {
            self.naming = None;
            self.tell(format!("Saved as {}.", self.active.name), false);
        }
    }

    /// Deletes the voice, if it is one of the user's own.
    pub fn delete(&mut self) {
        let name = self.active.name.clone();
        if self.change(&format!("deleting {name}"), |v| v.delete(&name)) {
            self.stop();
            self.tell(format!("{name} is deleted."), false);
        }
    }

    /// Takes the last change back.
    pub fn undo(&mut self) {
        self.moving = None;
        self.note = None;
        self.naming = None;
        let undone = self.store.undo();
        self.read();
        match undone {
            Ok(what) => self.tell(format!("Undone: {what}."), false),
            Err(why) => self.tell(why, true),
        }
    }

    /// Puts a file with a mistake in it aside and begins a new one.
    pub fn start_afresh(&mut self) {
        let aside = self.store.set_aside();
        self.read();
        match aside {
            Ok(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.tell(format!("The old file is kept beside it, as {name}."), false);
            }
            Err(why) => self.tell(why, true),
        }
    }

    /// Whether the voice is speaking for this page.
    #[must_use]
    pub const fn is_speaking(&self) -> bool {
        self.speaking.is_some()
    }

    /// Test pressed: says the text, or stops if that is what it is saying.
    pub fn test(&mut self) {
        let same = |(_, text): &(u32, String)| *text == self.text;
        if self.speaking.as_ref().is_some_and(same) {
            self.stop();
        } else {
            self.speak();
        }
    }

    /// Says the text in the box with the values on the page.
    fn speak(&mut self) {
        // Without the files there is a button for that on the page.
        if !self.have_files || self.text.trim().is_empty() {
            return;
        }
        self.last_id = self.last_id.wrapping_add(1);
        let request = SpeechRequest::Sample {
            id: self.last_id,
            text: self.text.clone(),
            voice: Value::Object(self.profile().values()),
        };
        match self.outside.speaker.send(&request) {
            Ok(()) => self.speaking = Some((self.last_id, self.text.clone())),
            Err(why) => {
                self.speaking = None;
                self.tell(why, true);
            }
        }
    }

    /// Silence. Anything the AI is saying goes on.
    pub fn stop(&mut self) {
        if self.speaking.take().is_some()
            && let Err(why) = self.outside.speaker.send(&SpeechRequest::EndSample)
        {
            self.tell(why, true);
        }
    }

    /// Begins to download the voice's files. The user has just been told how much and from where.
    pub fn get_files(&mut self) {
        self.notice = None;
        if let Err(why) = self.outside.fetch.start() {
            self.tell(why, true);
        }
    }

    /// Stops the download.
    pub fn stop_getting(&mut self) {
        self.outside.fetch.stop();
        self.tell("The download was stopped, and nothing was kept.", false);
    }
}

impl Page for VoicePage {
    fn title(&self) -> &'static str {
        "Voice"
    }

    fn tick(&mut self) {
        while let Some(event) = self.outside.speaker.hear() {
            match event {
                SpeechEvent::SampleEnded { id } => {
                    self.speaking.take_if(|(speaking, _)| *speaking == id);
                }
                SpeechEvent::Failed { message } => {
                    self.speaking = None;
                    self.tell(message, true);
                }
                SpeechEvent::Ready => {}
            }
        }
        if self.moving.is_none() && self.stamps() != self.seen {
            self.read();
        }
        if let Some(ended) = self.outside.fetch.ended() {
            self.have_files = (self.outside.have_files)();
            match ended {
                Ok(()) => {
                    self.tell("The voice is here.", false);
                    self.speak();
                }
                Err(why) => self.tell(why, true),
            }
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        view::show(self, ui);
    }
}

#[cfg(test)]
mod tests;
