//! The memory file: loading it, changing it, and putting the last change back.
//!
//! # The file
//! `memory.toml` in the memory folder ([`crate::memory::file`]) is meant to be opened in an
//! editor:
//!
//! ```toml
//! version = 1
//! next_id = 2
//!
//! [[entry]]
//! id = 1
//! text = "I prefer dark wallpapers"
//! created = "2026-12-24T07:15:02Z"
//! source = "chat"
//! labels = ["private"]
//! conversation = []
//! local_only = false
//! approved = true
//! ```
//!
//! Only `text` is required in an entry written by hand. Such an entry gets a number when
//! the file is next saved, and the careful defaults: every label, local only and not
//! approved, so no model sees it. Writing `labels = ["private"]` and `approved = true`
//! beside it by hand is the user saying "these are my words", and puts it in use (with
//! `local_only = false`, for cloud providers too); so does retyping it with
//! `trellis-ai memory edit N --text ...`, and so does Ctrl+Enter on it in the chat panel
//! ([`Store::confirm_shown`]). `trellis-ai memory approve` alone does not: it cannot know
//! where text in a file came from.
//! Comments are not kept across a save. A file that is not valid TOML, has a field this
//! build does not know, or uses one number twice is **never used and never overwritten**:
//! memory stays off, with a message, until the user fixes it (or runs
//! `trellis-ai memory forget --all`). That is deliberate: a guess could drop what the user
//! wrote.
//!
//! # Keeping it small
//! * [`Limits`]: saving is refused at `max_entries`, and an entry longer than
//!   `max_entry_chars` is refused. Nothing is evicted silently.
//! * Duplicates merge: a new entry that is in use, whose key words are at least
//!   [`SAME_ENOUGH_PERCENT`] the same as those of another in use, replaces its text and
//!   keeps its number. Newer wording wins. ("... light wallpapers" after "... dark
//!   wallpapers" differs too much to merge; both stay until one is forgotten.) An entry on
//!   the review list or of outside origin never merges, so it cannot change what a model
//!   is given.
//!
//! # Undo
//! The last change (save, merge, edit, approval or removal) is kept in `undo.toml` beside
//! the file for [`UNDO_KEEP_HOURS`], then deleted the next time memory is changed. One
//! level, no redo. `forget --all` deletes it too, and cannot be undone.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::entry::{Entry, Source, clean, key_words, shared_words};
use super::file::PrivateDir;
use super::labels::Labels;
use super::secrets::{Secret, looks_like_secret};

/// The memory file's name.
pub const FILE_NAME: &str = "memory.toml";

/// The undo journal's name.
const UNDO_NAME: &str = "undo.toml";

/// The format version written and accepted.
pub const FILE_VERSION: u32 = 1;

/// Largest memory file read, in bytes: room for the largest allowed store, with slack.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// How alike two entries' key words must be to count as one, in percent of all their words.
pub const SAME_ENOUGH_PERCENT: usize = 80;

/// How long the last change can be undone, in hours.
pub const UNDO_KEEP_HOURS: i64 = 24;

/// The first lines of every file Trellis writes.
const HEADER: &str = "\
# What the Trellis AI remembers about you. You can edit this file.
# `trellis-ai memory list` shows how it was understood; `trellis-ai memory edit` checks it.
# Never put passwords or keys here.
# An entry is given to the AI only with approved = true and without the label \"untrusted\"
# (text that may not be your own words; `accepted` records that you accepted such text in
# the chat panel, for exactly that text). An entry without labels has all of them, so for
# an entry you write here yourself add:  labels = [\"private\"]  and  approved = true
# local_only = true keeps an entry from cloud providers; that is also what a missing
# local_only means.
";

/// The store's size limits (from `[ai.memory]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most entries.
    pub max_entries: usize,
    /// Longest entry, in characters.
    pub max_entry_chars: usize,
}

/// Why memory could not be read or changed. No variant's message holds memory text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The folder or a file could not be read or written.
    #[error("the memory folder cannot be used: {0}")]
    Io(String),
    /// The file is there but cannot be understood. `detail` may quote the file, so it is
    /// only for the user's own terminal, never a log.
    #[error(
        "the memory file has a mistake{}; it is not used until that is fixed (`trellis-ai memory edit`)",
        at_line(*.line)
    )]
    Invalid {
        /// The line of the mistake, when known.
        line: Option<usize>,
        /// The parser's own words.
        detail: String,
    },
    /// The text looks like a secret.
    #[error("that looks like {0}, and memory never keeps secrets")]
    Secret(Secret),
    /// The text is longer than the limit.
    #[error("that is longer than the {0} characters one entry may have")]
    TooLong(usize),
    /// There is no text.
    #[error("there is nothing to remember")]
    Empty,
    /// The store is full.
    #[error("memory is full ({0} entries); forget something first")]
    Full(usize),
    /// No entry has this number.
    #[error("there is no entry {0}")]
    NoSuchEntry(u32),
    /// The entry's text is not the text that was shown for approval.
    #[error("entry {0} no longer says what was shown, so it was not approved")]
    Changed(u32),
    /// There is no recent change to undo.
    #[error("there is no recent memory change to undo")]
    NothingToUndo,
}

fn at_line(line: Option<usize>) -> String {
    line.map_or_else(String::new, |line| format!(" on line {line}"))
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryFile {
    version: u32,
    #[serde(default)]
    next_id: u32,
    #[serde(default, rename = "entry")]
    entries: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoFile {
    at: String,
    kind: String,
    #[serde(default, rename = "entry")]
    entries: Vec<Entry>,
}

/// Everything remembered, as loaded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Memory {
    /// The entries, by number.
    pub entries: Vec<Entry>,
    next_id: u32,
}

impl Memory {
    /// The entry numbered `id`.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// A number no entry has or had. `None` when the numbers have run out (an entry
    /// numbered `u32::MAX`, which only a hand-edited file can hold): giving out a number
    /// twice would make a file that cannot be read.
    fn take_id(&mut self) -> Option<u32> {
        let highest = self.entries.iter().map(|e| e.id).max().unwrap_or(0);
        let id = self.next_id.max(highest.checked_add(1)?).max(1);
        self.next_id = id.saturating_add(1);
        Some(id)
    }

    /// Reads the file's text.
    ///
    /// # Errors
    /// [`StoreError::Invalid`].
    pub fn parse(text: &str) -> Result<Self, StoreError> {
        let invalid = |line, detail: String| StoreError::Invalid { line, detail };
        let file: MemoryFile = toml::from_str(text).map_err(|e| {
            let line = e
                .span()
                .and_then(|span| text.get(..span.start))
                .map(|before| before.matches('\n').count().saturating_add(1));
            invalid(line, e.to_string())
        })?;
        if file.version != FILE_VERSION {
            return Err(invalid(
                None,
                format!("version {} is not one this Trellis reads", file.version),
            ));
        }
        let mut memory = Self {
            entries: Vec::with_capacity(file.entries.len()),
            next_id: file.next_id,
        };
        let mut unnumbered = Vec::new();
        for mut entry in file.entries {
            entry.text = clean(&entry.text);
            entry.created = clean(&entry.created);
            // Memory is private whatever the file says.
            entry.labels.private = true;
            if entry.text.is_empty() {
                continue;
            }
            if entry.id == 0 {
                unnumbered.push(entry);
            } else if memory.get(entry.id).is_some() {
                return Err(invalid(
                    None,
                    format!("two entries have the number {}", entry.id),
                ));
            } else {
                memory.entries.push(entry);
            }
        }
        for mut entry in unnumbered {
            entry.id = memory.take_id().ok_or_else(|| {
                invalid(None, "an entry has the highest number there is".to_owned())
            })?;
            memory.entries.push(entry);
        }
        memory.entries.sort_by_key(|entry| entry.id);
        Ok(memory)
    }

    fn render(&self) -> Result<String, StoreError> {
        let file = MemoryFile {
            version: FILE_VERSION,
            next_id: self.next_id,
            entries: self.entries.clone(),
        };
        let body = toml::to_string(&file).map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(format!("{HEADER}\n{body}"))
    }
}

/// Why an entry is never put into a prompt, though it is in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// The user has not accepted its exact text: it is on the review list.
    Unapproved,
    /// Its words may not be the user's own (`untrusted`) and the user has not accepted
    /// this exact text in the chat panel. `memory approve` does not change that; Ctrl+Enter
    /// on it in the panel records the acceptance (the label stays), and typing it again
    /// (`trellis-ai memory edit N --text ...`) makes it the user's own.
    Outside,
    /// It looks like a secret.
    Secret(Secret),
    /// It is longer than `max_entry_chars`.
    TooLong,
}

/// Whether `entry` must stay out of every prompt.
#[must_use]
pub fn held(entry: &Entry, limits: Limits) -> Option<Held> {
    if !entry.approved {
        return Some(Held::Unapproved);
    }
    if entry.labels.untrusted && !entry.is_accepted() {
        return Some(Held::Outside);
    }
    if entry.text.chars().count() > limits.max_entry_chars {
        return Some(Held::TooLong);
    }
    looks_like_secret(&entry.text).map(Held::Secret)
}

/// Where a new entry comes from, decided by code before [`Store::add`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    /// The way it arrived.
    pub source: Source,
    /// The labels of the text itself.
    pub labels: Labels,
    /// The labels of the conversation it was saved from.
    pub conversation: Labels,
    /// Whether it is kept from providers off this machine.
    pub local_only: bool,
    /// Whether the user's acceptance of the exact text is already given.
    pub approved: bool,
}

/// What [`Store::add`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The entry as it now stands.
    pub entry: Entry,
    /// Whether it replaced an entry that said nearly the same.
    pub merged: bool,
}

/// What [`Store::undo`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undone {
    /// A save was taken back; this entry is gone again.
    Unsaved(Entry),
    /// These entries are back as they were (after a removal, a merge, an edit or an
    /// approval).
    Restored(Vec<Entry>),
}

/// A change to one entry's fields ([`Store::edit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Edit<'a> {
    /// New text, if it changes.
    pub text: Option<&'a str>,
    /// Whether it is local only, if that changes.
    pub local_only: Option<bool>,
}

/// The memory folder and its limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: std::path::PathBuf,
    limits: Limits,
}

/// Seconds-precision UTC, as written in the file.
fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// What a change leaves for undo: its kind and the entries as they were.
type UndoRecord = Option<(&'static str, Vec<Entry>)>;

/// The kind of a change that is written without touching the undo record: a save that only
/// waits on the review list. Such a save can come from a message the user did not type, and
/// must not cost the user the way back from their own last change.
const KEEPS_UNDO: &str = "";

/// Whether two texts say nearly the same (see the module docs).
fn same_enough(a: &str, b: &str) -> bool {
    let (ours, theirs) = (key_words(a), key_words(b));
    if ours.is_empty() || theirs.is_empty() {
        return a.to_lowercase() == b.to_lowercase();
    }
    let shared = shared_words(&ours, &theirs);
    let all = ours
        .len()
        .saturating_add(theirs.len())
        .saturating_sub(shared);
    shared.saturating_mul(100) >= all.saturating_mul(SAME_ENOUGH_PERCENT)
}

impl Store {
    /// The store in folder `dir` (made at the first save).
    #[must_use]
    pub const fn new(dir: std::path::PathBuf, limits: Limits) -> Self {
        Self { dir, limits }
    }

    /// The memory file's path, for showing to the user and for their editor.
    #[must_use]
    pub fn path(&self) -> std::path::PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// The limits.
    #[must_use]
    pub const fn limits(&self) -> Limits {
        self.limits
    }

    fn read(dir: &PrivateDir) -> Result<Memory, StoreError> {
        let Some(bytes) = dir.read(FILE_NAME, MAX_FILE_BYTES)? else {
            return Ok(Memory::default());
        };
        let text = String::from_utf8(bytes).map_err(|e| StoreError::Invalid {
            line: None,
            detail: e.to_string(),
        })?;
        Memory::parse(&text)
    }

    /// Everything remembered. No folder or no file means nothing; nothing is created.
    ///
    /// # Errors
    /// [`StoreError::Io`] or [`StoreError::Invalid`].
    pub fn load(&self) -> Result<Memory, StoreError> {
        PrivateDir::open(&self.dir, false)?
            .map_or_else(|| Ok(Memory::default()), |dir| Self::read(&dir))
    }

    /// Deletes an undo record that is too old to use, so that what was forgotten does not
    /// stay on disk until the next change. Called at the start of every `ask` and every
    /// `trellis-ai memory` command. Creates nothing; a folder that is busy is left for the
    /// next time.
    pub fn expire(&self, now: DateTime<Utc>) {
        if let Ok(Some(dir)) = PrivateDir::open(&self.dir, false)
            && dir.lock().is_ok()
        {
            Self::expire_undo(&dir, now);
        }
    }

    /// Runs `change` on the loaded memory with the folder locked; when it returns the undo
    /// record of what it did, saves both.
    fn change<T>(
        &self,
        now: DateTime<Utc>,
        change: impl FnOnce(&mut Memory) -> Result<(T, UndoRecord), StoreError>,
    ) -> Result<T, StoreError> {
        let dir = PrivateDir::open(&self.dir, true)?
            .ok_or_else(|| StoreError::Io("the folder is missing".to_owned()))?;
        dir.lock()?;
        let mut memory = Self::read(&dir)?;
        Self::expire_undo(&dir, now);
        let (result, undo) = change(&mut memory)?;
        if let Some((kind, entries)) = undo {
            dir.write(FILE_NAME, memory.render()?.as_bytes())?;
            if kind == KEEPS_UNDO {
                return Ok(result);
            }
            let undo = UndoFile {
                at: stamp(now),
                kind: kind.to_owned(),
                entries,
            };
            let text = toml::to_string(&undo).map_err(|e| StoreError::Io(e.to_string()))?;
            dir.write(UNDO_NAME, text.as_bytes())?;
        }
        Ok(result)
    }

    fn read_undo(dir: &PrivateDir) -> Option<UndoFile> {
        let bytes = dir.read(UNDO_NAME, MAX_FILE_BYTES).ok()??;
        toml::from_str(&String::from_utf8(bytes).ok()?).ok()
    }

    /// Deletes an undo record that is too old, unreadable or from the future.
    fn expire_undo(dir: &PrivateDir, now: DateTime<Utc>) {
        let fresh = Self::read_undo(dir).is_some_and(|undo| {
            DateTime::parse_from_rfc3339(&undo.at).is_ok_and(|at| {
                let age = now.signed_duration_since(at);
                age >= chrono::Duration::zero() && age < chrono::Duration::hours(UNDO_KEEP_HOURS)
            })
        });
        if !fresh {
            let _ = dir.remove(UNDO_NAME);
        }
    }

    /// Checks `text` against the rules every entry obeys and returns it [`clean`].
    ///
    /// # Errors
    /// [`StoreError::Empty`], [`StoreError::TooLong`] or [`StoreError::Secret`].
    pub fn admit(&self, text: &str) -> Result<String, StoreError> {
        let text = clean(text);
        if text.is_empty() {
            return Err(StoreError::Empty);
        }
        if text.chars().count() > self.limits.max_entry_chars {
            return Err(StoreError::TooLong(self.limits.max_entry_chars));
        }
        looks_like_secret(&text).map_or(Ok(text), |kind| Err(StoreError::Secret(kind)))
    }

    /// Remembers `text`. An approved entry merges into an approved one that says nearly
    /// the same; one waiting for approval is always kept apart.
    ///
    /// # Errors
    /// What [`Self::admit`] refuses, [`StoreError::Full`], or a file problem.
    pub fn add(&self, text: &str, origin: Origin, now: DateTime<Utc>) -> Result<Saved, StoreError> {
        let text = self.admit(text)?;
        let labels = origin.labels.with(Labels::PRIVATE);
        // Only text that is in use merges, and only into text that is in use: what waits
        // or came from outside can never change what a model is given.
        let mergeable = origin.approved && !labels.untrusted;
        self.change(now, |memory| {
            let twin = memory
                .entries
                .iter_mut()
                // Text accepted in the panel is not merged into either: the acceptance is
                // for those words, and new words would silently end it.
                .filter(|old| mergeable && !old.labels.untrusted)
                .filter(|old| held(old, self.limits).is_none())
                .find(|old| same_enough(&text, &old.text));
            if let Some(old) = twin {
                let before = old.clone();
                old.text = text;
                old.source = origin.source;
                // A merge never makes an entry travel further, and labels only grow.
                old.local_only |= origin.local_only;
                old.labels = old.labels.with(labels);
                old.conversation = old.conversation.with(origin.conversation);
                let saved = Saved {
                    entry: old.clone(),
                    merged: true,
                };
                return Ok((saved, Some(("replaced", vec![before]))));
            }
            if memory.entries.len() >= self.limits.max_entries {
                return Err(StoreError::Full(self.limits.max_entries));
            }
            let entry = Entry {
                id: memory
                    .take_id()
                    .ok_or(StoreError::Full(self.limits.max_entries))?,
                text,
                created: stamp(now),
                source: origin.source,
                provider: None,
                labels,
                conversation: origin.conversation,
                local_only: origin.local_only,
                approved: origin.approved,
                accepted: None,
            };
            memory.entries.push(entry.clone());
            let saved = Saved {
                entry: entry.clone(),
                merged: false,
            };
            let kind = if origin.approved { "saved" } else { KEEPS_UNDO };
            Ok((saved, Some((kind, vec![entry]))))
        })
    }

    /// Changes one entry with the folder locked, leaving the old one for undo.
    fn change_entry(
        &self,
        id: u32,
        now: DateTime<Utc>,
        change: impl FnOnce(&mut Entry) -> Result<(), StoreError>,
    ) -> Result<Entry, StoreError> {
        self.change(now, |memory| {
            let entry = memory
                .entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or(StoreError::NoSuchEntry(id))?;
            let before = entry.clone();
            change(entry)?;
            Ok((entry.clone(), Some(("replaced", vec![before]))))
        })
    }

    /// Changes entry `id` from the command line (`trellis-ai memory edit`). New text no
    /// longer counts as pasted, but it **waits**: a command the model proposed can run
    /// `trellis-ai memory` as the user, so nothing that arrives that way is in use until
    /// the user accepts its exact text ([`Self::approve`]).
    ///
    /// # Errors
    /// [`StoreError::NoSuchEntry`], what [`Self::admit`] refuses, or a file problem.
    pub fn edit(&self, id: u32, edit: Edit<'_>, now: DateTime<Utc>) -> Result<Entry, StoreError> {
        let text = edit.text.map(|text| self.admit(text)).transpose()?;
        self.change_entry(id, now, |entry| {
            if let Some(text) = text {
                entry.text = text;
                entry.source = Source::Cli;
                entry.provider = None;
                entry.labels.untrusted = false;
                entry.accepted = None;
                entry.conversation = Labels::NONE;
                // Whoever ran the command, the new text waits until it is accepted.
                entry.approved = false;
            }
            if let Some(local_only) = edit.local_only {
                entry.local_only = local_only;
            }
            Ok(())
        })
    }

    /// The chat panel's two controls, each bound to the text the panel showed (`shown`):
    /// the user saw exactly that and pressed the panel's chord for it.
    ///
    /// With `share` false this accepts a waiting entry: it is approved, and the
    /// acceptance of this exact text is recorded ([`Entry::accepted`]), which puts an
    /// `untrusted` entry in use while its label stays (unlike [`Self::approve`] in a
    /// terminal, which records nothing of the kind). With `share` true it lets
    /// a local-only entry be given to cloud providers; nothing else about it changes.
    ///
    /// # Errors
    /// [`StoreError::NoSuchEntry`], [`StoreError::Changed`] when the entry's text is not
    /// `shown`, what [`Self::admit`] refuses, or a file problem.
    pub fn confirm_shown(
        &self,
        id: u32,
        shown: &str,
        share: bool,
        now: DateTime<Utc>,
    ) -> Result<Entry, StoreError> {
        self.change_entry(id, now, |entry| {
            if entry.text != shown {
                return Err(StoreError::Changed(id));
            }
            if share {
                entry.local_only = false;
            } else {
                self.admit(&entry.text)?;
                entry.approved = true;
                // The label stays: where the words came from is not rewritten.
                entry.accepted = Some(entry.check());
            }
            Ok(())
        })
    }

    /// Records the user's acceptance of entry `id`. `check` is the fingerprint of the text
    /// they were shown ([`Entry::check`]); the acceptance counts only for that exact text.
    /// The labels stay: acceptance says the user has read it, not where it came from, so
    /// an `untrusted` entry is still not given to any model afterwards ([`held`]).
    ///
    /// # Errors
    /// [`StoreError::NoSuchEntry`], [`StoreError::Changed`], what [`Self::admit`] refuses
    /// (a secret typed into the file is not approvable), or a file problem.
    pub fn approve(&self, id: u32, check: &str, now: DateTime<Utc>) -> Result<Entry, StoreError> {
        self.change_entry(id, now, |entry| {
            if entry.check() != check {
                return Err(StoreError::Changed(id));
            }
            self.admit(&entry.text)?;
            entry.approved = true;
            Ok(())
        })
    }

    /// Forgets the entries numbered `ids` and returns them. All or nothing.
    ///
    /// # Errors
    /// [`StoreError::NoSuchEntry`] for the first number that is not there, or a file problem.
    pub fn forget(&self, ids: &[u32], now: DateTime<Utc>) -> Result<Vec<Entry>, StoreError> {
        self.change(now, |memory| {
            if let Some(missing) = ids.iter().find(|id| memory.get(**id).is_none()) {
                return Err(StoreError::NoSuchEntry(*missing));
            }
            let (gone, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut memory.entries)
                .into_iter()
                .partition(|entry| ids.contains(&entry.id));
            memory.entries = kept;
            let undo = (!gone.is_empty()).then(|| ("removed", gone.clone()));
            Ok((gone, undo))
        })
    }

    /// Erases everything: the file, the undo record, the `extra` files in the folder
    /// (what [`crate::memory::context`] keeps) and any half-written copy a run that died
    /// left behind. Works on a file that cannot be read, too.
    ///
    /// # Errors
    /// [`StoreError::Io`] if something exists but cannot be removed.
    pub fn forget_all(&self, extra: &[String]) -> Result<(), StoreError> {
        let Some(dir) = PrivateDir::open(&self.dir, false)? else {
            return Ok(());
        };
        dir.lock()?;
        dir.remove(FILE_NAME)?;
        dir.remove(UNDO_NAME)?;
        for name in extra {
            dir.remove(name)?;
        }
        dir.remove_temporaries()?;
        Ok(())
    }

    /// Puts the last change back, if it was made in the last [`UNDO_KEEP_HOURS`].
    ///
    /// # Errors
    /// [`StoreError::NothingToUndo`], or a file problem.
    pub fn undo(&self, now: DateTime<Utc>) -> Result<Undone, StoreError> {
        let Some(dir) = PrivateDir::open(&self.dir, false)? else {
            return Err(StoreError::NothingToUndo);
        };
        dir.lock()?;
        Self::expire_undo(&dir, now);
        let undo = Self::read_undo(&dir).ok_or(StoreError::NothingToUndo)?;
        let mut memory = Self::read(&dir)?;
        let ids: Vec<u32> = undo.entries.iter().map(|entry| entry.id).collect();
        let done = if undo.kind == "saved" {
            let at = memory
                .entries
                .iter()
                .position(|entry| ids.contains(&entry.id));
            let gone = at.map(|at| memory.entries.remove(at));
            Undone::Unsaved(gone.ok_or(StoreError::NothingToUndo)?)
        } else {
            // "removed" and "replaced": the recorded entries come back as they were.
            memory.entries.retain(|entry| !ids.contains(&entry.id));
            memory.entries.extend(undo.entries.iter().cloned());
            memory.entries.sort_by_key(|entry| entry.id);
            Undone::Restored(undo.entries)
        };
        dir.write(FILE_NAME, memory.render()?.as_bytes())?;
        dir.remove(UNDO_NAME)?;
        Ok(done)
    }

    /// Makes an empty memory file if there is none, so that an editor has one to open.
    ///
    /// # Errors
    /// [`StoreError::Io`].
    pub fn ensure_file(&self) -> Result<(), StoreError> {
        let dir = PrivateDir::open(&self.dir, true)?
            .ok_or_else(|| StoreError::Io("the folder is missing".to_owned()))?;
        dir.lock()?;
        if dir.read(FILE_NAME, MAX_FILE_BYTES)?.is_none() {
            dir.write(FILE_NAME, Memory::default().render()?.as_bytes())?;
        }
        Ok(())
    }

    /// Reads the small file `name` kept beside the memory (see [`crate::memory::context`]).
    #[must_use]
    pub fn note(&self, name: &str) -> Option<String> {
        let dir = PrivateDir::open(&self.dir, false).ok()??;
        String::from_utf8(dir.read(name, 4096).ok()??).ok()
    }

    /// Writes the small file `name`; `None` removes it.
    ///
    /// # Errors
    /// [`StoreError::Io`].
    pub fn set_note(&self, name: &str, text: Option<&str>) -> Result<(), StoreError> {
        match (text, PrivateDir::open(&self.dir, text.is_some())?) {
            (Some(text), Some(dir)) => dir.write(name, text.as_bytes())?,
            (None, Some(dir)) => {
                dir.remove(name)?;
            }
            (_, None) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
