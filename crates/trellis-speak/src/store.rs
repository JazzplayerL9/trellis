//! Keeping the voices: the file, taking changes back, and noticing changes.
//!
//! `voices.toml` lies with the rest of the user's Trellis settings and can be edited by hand; the
//! programs rewrite it, so comments in it do not last. A change is made on the file as it is at
//! that moment, under a lock, and either written whole or not at all. What it was before goes into
//! a history in the state folder, from which [`Store::undo`] takes it back, from any program. A
//! file with a mistake in it is never overwritten: [`Store::set_aside`] keeps it under another
//! name when the user asks for a fresh start.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use trellis_proto::xdg::{BaseDir, base_dir};

use crate::settings;
use crate::voices::Voices;

/// Most changes that can be taken back.
pub const MOST_UNDO: usize = 50;

/// Longest file that is read, in bytes.
const LONGEST_FILE: u64 = 1024 * 1024;

const HEADER: &str = "# The voices of Trellis. Change them with trellis-settings or `trellis-speak`, or here.\n\
# Comments you add are lost when a program changes something.\n\n";

/// Where everything about the voice is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The voices file.
    pub voices: PathBuf,
    /// What changes can be taken back.
    pub history: PathBuf,
    /// The folder with `say.conf` and `lexicon.tsv`.
    pub cadenzia: PathBuf,
    /// What `~/` means.
    pub home: Option<PathBuf>,
}

impl Places {
    /// The usual ones: `~/.config/trellis/voices.toml`, `~/.config/cadenzia` and
    /// `~/.local/state/trellis`, or as the XDG variables say.
    #[must_use]
    pub fn standard() -> Self {
        let base = |kind| base_dir(kind).unwrap_or_default();
        Self {
            voices: base(BaseDir::Config).join("trellis/voices.toml"),
            history: base(BaseDir::State).join("trellis/voices-undo.json"),
            cadenzia: base(BaseDir::Config).join("cadenzia"),
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }

    /// The same names inside `dir`, for tests and for trying things out.
    #[must_use]
    pub fn inside(dir: &Path) -> Self {
        Self {
            voices: dir.join("config/trellis/voices.toml"),
            history: dir.join("state/trellis/voices-undo.json"),
            cadenzia: dir.join("config/cadenzia"),
            home: Some(dir.to_owned()),
        }
    }
}

/// When a file was changed and how long it is; `None` if it is not there.
pub type Stamp = Option<(SystemTime, u64)>;

/// The stamp of the file at `path`.
#[must_use]
pub fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// A change that can be taken back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Step {
    /// What it was, for people.
    what: String,
    /// The file before, if there was one.
    before: Option<String>,
    /// The file after.
    after: String,
}

/// The user's voices on disk.
#[derive(Debug, Clone)]
pub struct Store {
    places: Places,
}

impl Store {
    /// The voices kept in `places`. Nothing is read or made yet.
    #[must_use]
    pub const fn new(places: Places) -> Self {
        Self { places }
    }

    /// Where they are.
    #[must_use]
    pub const fn places(&self) -> &Places {
        &self.places
    }

    /// The voices as the files say now.
    ///
    /// # Errors
    /// What is wrong with the file, in a sentence.
    pub fn voices(&self) -> Result<Voices, String> {
        self.parse(self.read()?.as_deref())
    }

    fn parse(&self, text: Option<&str>) -> Result<Voices, String> {
        let mine = settings::my_voice(&self.places.cadenzia);
        Voices::parse(text.unwrap_or_default(), mine)
    }

    fn read(&self) -> Result<Option<String>, String> {
        let path = &self.places.voices;
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() > LONGEST_FILE => {
                return Err("The voices file is far too long.".to_owned());
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => {}
        }
        std::fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("The voices file cannot be read: {e}."))
    }

    /// Makes one change, called `what`, and writes it down.
    ///
    /// # Errors
    /// What `edit` says, or a sentence if the file has a mistake or cannot be written. Nothing is
    /// changed then.
    pub fn change<T>(
        &self,
        what: &str,
        edit: impl FnOnce(&mut Voices) -> Result<T, String>,
    ) -> Result<T, String> {
        let _lock = self.lock()?;
        let before = self.read()?;
        let old = self.parse(before.as_deref())?;
        let mut new = old.clone();
        let result = edit(&mut new)?;
        if new == old {
            return Ok(result);
        }
        let after = format!("{HEADER}{}", new.to_text()?);
        // What is written must be readable again.
        self.parse(Some(&after))?;
        self.write(&self.places.voices, &after)?;
        let mut history = self.history();
        history.push(Step {
            what: what.to_owned(),
            before,
            after,
        });
        self.keep(&history);
        Ok(result)
    }

    /// Takes the last change back and says what it was.
    ///
    /// # Errors
    /// A sentence if there is none, if the file was changed by other means since, or if it cannot
    /// be written.
    pub fn undo(&self) -> Result<String, String> {
        let _lock = self.lock()?;
        let mut history = self.history();
        let step = history.pop().ok_or("There is nothing to undo.")?;
        if self.read()?.as_ref() != Some(&step.after) {
            return Err(
                "The voices file was edited since the last change, so nothing was undone."
                    .to_owned(),
            );
        }
        match &step.before {
            Some(before) => self.write(&self.places.voices, before)?,
            None => std::fs::remove_file(&self.places.voices)
                .map_err(|e| format!("The voices file cannot be removed: {e}."))?,
        }
        self.keep(&history);
        Ok(step.what)
    }

    /// What [`Self::undo`] would take back.
    #[must_use]
    pub fn last_change(&self) -> Option<String> {
        let step = self.history().pop()?;
        let now = self.read().ok().flatten();
        (now.as_ref() == Some(&step.after)).then_some(step.what)
    }

    /// Renames a file with a mistake in it, so that a new one can be begun, and says where it is.
    ///
    /// # Errors
    /// A sentence if it cannot be renamed.
    pub fn set_aside(&self) -> Result<PathBuf, String> {
        let _lock = self.lock()?;
        let free = (1..1000)
            .map(|n| {
                self.places
                    .voices
                    .with_extension(format!("broken-{n}.toml"))
            })
            .find(|path| !path.exists())
            .ok_or("There are too many old voices files.")?;
        std::fs::rename(&self.places.voices, &free)
            .map_err(|e| format!("The voices file cannot be renamed: {e}."))?;
        Ok(free)
    }

    fn history(&self) -> Vec<Step> {
        let text = std::fs::read(&self.places.history).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    /// Writes the history. Without it nothing is lost but the undo.
    fn keep(&self, history: &[Step]) {
        let from = history.len().saturating_sub(MOST_UNDO);
        if let Ok(text) = serde_json::to_string(history.get(from..).unwrap_or_default()) {
            let _ = self.write(&self.places.history, &text);
        }
    }

    fn lock(&self) -> Result<File, String> {
        let path = self.places.history.with_extension("lock");
        let locked = make_folder_of(&path).and_then(|()| {
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(&path)?;
            file.lock()?;
            Ok(file)
        });
        locked.map_err(|e| format!("{} cannot be used: {e}.", path.display()))
    }

    /// Puts `text` at `path` in one step. A symbolic link stays one: what it points at is replaced.
    #[allow(clippy::unused_self)] // so that nobody writes without a store, which holds the lock
    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let new = path.with_extension(format!("new-{}", std::process::id()));
        let written = make_folder_of(&path).and_then(|()| {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&new, &path)
        });
        written.map_err(|e| {
            let _ = std::fs::remove_file(&new);
            format!("{} cannot be written: {e}.", path.display())
        })
    }
}

fn make_folder_of(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Dir;
    use crate::voices::MY_VOICE;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn store(dir: &Dir) -> Store {
        Store::new(Places::inside(&dir.0))
    }

    fn slower(voices: &mut Voices) -> Result<(), String> {
        voices.set("SugarDoll", "speed", 0.9.into())
    }

    #[test]
    fn changes_are_kept_and_taken_back_one_by_one() -> TestResult {
        let dir = Dir::new("store-undo")?;
        let store = store(&dir);
        assert_eq!(store.last_change(), None);
        assert!(store.undo().is_err());
        store.change("the voice", |v| v.choose("SugarDoll"))?;
        store.change("the speed", slower)?;
        // Nothing new, so nothing to take back.
        store.change("again", slower)?;
        let text = std::fs::read_to_string(&store.places().voices)?;
        assert!(
            text.starts_with(HEADER) && text.contains("speed = 0.9"),
            "{text}"
        );
        // Another program sees and undoes the same.
        let other = Store::new(store.places().clone());
        assert_eq!(other.voices()?.active().changed, ["speed"]);
        assert_eq!(other.last_change().as_deref(), Some("the speed"));
        assert_eq!(other.undo()?, "the speed");
        assert!(store.voices()?.active().changed.is_empty());
        assert_eq!(store.undo()?, "the voice");
        assert!(
            !store.places().voices.exists(),
            "as if nothing had happened"
        );
        assert!(store.undo().is_err());
        Ok(())
    }

    #[test]
    fn the_history_does_not_grow_for_ever() -> TestResult {
        let dir = Dir::new("store-long")?;
        let store = store(&dir);
        for n in 0..MOST_UNDO + 3 {
            let name = if n % 2 == 0 {
                "SugarDoll"
            } else {
                "BritishMate"
            };
            store.change(&n.to_string(), |v| v.choose(name))?;
        }
        assert_eq!(store.history().len(), MOST_UNDO);
        assert_eq!(store.undo()?, (MOST_UNDO + 2).to_string());
        Ok(())
    }

    #[test]
    fn a_file_edited_by_hand_is_not_overwritten_by_an_undo() -> TestResult {
        let dir = Dir::new("store-hand")?;
        let store = store(&dir);
        store.change("the voice", |v| v.choose("SugarDoll"))?;
        let mine = "active = \"BritishMate\" # mine\n";
        std::fs::write(&store.places().voices, mine)?;
        assert_eq!(store.last_change(), None);
        assert!(store.undo().is_err_and(|e| e.contains("edited")));
        assert_eq!(std::fs::read_to_string(&store.places().voices)?, mine);
        store.change("the speed", slower)?;
        assert_eq!(store.undo()?, "the speed");
        assert_eq!(std::fs::read_to_string(&store.places().voices)?, mine);
        Ok(())
    }

    #[test]
    fn a_file_with_a_mistake_is_kept() -> TestResult {
        let dir = Dir::new("store-bad")?;
        let store = store(&dir);
        store.change("the voice", |v| v.choose("SugarDoll"))?;
        std::fs::write(&store.places().voices, "active = 5\n")?;
        assert!(store.voices().is_err());
        assert!(store.change("the speed", slower).is_err());
        assert_eq!(
            std::fs::read_to_string(&store.places().voices)?,
            "active = 5\n"
        );
        let (first, _) = (
            store.set_aside()?,
            std::fs::write(&store.places().voices, "[")?,
        );
        let second = store.set_aside()?;
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(first)?, "active = 5\n");
        assert_eq!(store.voices()?.active().name, "WarmAssistant");
        store.change("the speed", slower)?;
        Ok(())
    }

    #[test]
    fn a_link_to_the_file_stays_one_and_say_conf_is_left_alone() -> TestResult {
        let dir = Dir::new("store-link")?;
        let store = store(&dir);
        let (voices, conf) = (
            &store.places().voices,
            store.places().cadenzia.join("say.conf"),
        );
        let real = dir.0.join("dotfiles.toml");
        std::fs::create_dir_all(voices.parent().ok_or("folder")?)?;
        std::fs::create_dir_all(&store.places().cadenzia)?;
        std::fs::write(&conf, "--voice af_bella --speed 1.2")?;
        std::fs::write(&real, "")?;
        std::os::unix::fs::symlink(&real, voices)?;
        assert_eq!(store.voices()?.active().name, MY_VOICE);
        store.change("the speed", |v| v.set(MY_VOICE, "speed", 1.0.into()))?;
        assert!(voices.is_symlink());
        assert!(std::fs::read_to_string(&real)?.contains("[voices.\"My voice\"]"));
        assert_eq!(
            std::fs::read_to_string(&conf)?,
            "--voice af_bella --speed 1.2"
        );
        let left = std::fs::read_dir(&dir.0)?.count();
        assert_eq!(
            left, 3,
            "config, state and the file: nothing half-written is left"
        );
        Ok(())
    }

    #[test]
    fn two_programs_do_not_lose_each_others_changes() -> TestResult {
        let dir = Dir::new("store-two")?;
        let store = store(&dir);
        std::thread::scope(|scope| {
            for key in ["speed", "pauses", "metal", "chorus"] {
                let store = store.clone();
                scope.spawn(move || store.change(key, |v| v.set("SugarDoll", key, 0.75.into())));
            }
        });
        let sugar = store.voices()?.get("SugarDoll").ok_or("gone")?;
        assert_eq!(sugar.changed.len(), 4, "{:?}", sugar.changed);
        assert_eq!(store.history().len(), 4);
        Ok(())
    }
}
