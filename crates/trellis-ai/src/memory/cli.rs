//! `trellis-ai memory`: reading, editing and deleting everything that is remembered.
//!
//! | command | does |
//! | :-- | :-- |
//! | `memory` or `memory list` | every entry, those that need attention first |
//! | `memory show N` | one entry with all its fields |
//! | `memory add [--local-only] TEXT` | saves TEXT (approved: the user typed it here) |
//! | `memory edit N [--text T] [--local-only \| --shared]` | changes one entry |
//! | `memory edit` | opens the file in `$VISUAL`/`$EDITOR`, then checks it |
//! | `memory approve N` | shows entry N's exact text and asks before it is used |
//! | `memory forget N...` | removes entries (undoable) |
//! | `memory forget --all` | erases everything, after asking; no undo |
//! | `memory undo` | puts the last change back |
//! | `memory path` | prints the file's path |
//!
//! These work whether or not `[ai.memory] enabled` is set, so memory can always be
//! inspected and erased, but not during Privacy Blackout or while locked: [`run`] asks the
//! [`Watch`] before it touches anything.
//!
//! The terminal is trusted UI: text typed here is the user's own, so `add` and `edit
//! --text` save approved entries without the `untrusted` label. `approve` never takes the
//! user's word for granted, though: it prints the exact text and asks, or (for the chat
//! panel) needs the fingerprint of the text that was shown.

use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Utc};
use clap::Subcommand;

use super::context::Sent;
use super::entry::{Entry, Source};
use super::labels::Labels;
use super::store::{Edit, Held, Origin, Store, StoreError, Undone, held};
use crate::watch::{Paused, Watch};

/// What `trellis-ai memory` can do.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum MemoryCommand {
    /// Show everything that is remembered.
    List,
    /// Show one entry with all its fields.
    Show {
        /// The entry's number.
        id: u32,
    },
    /// Remember something.
    Add {
        /// Keep it from providers that run off this machine.
        #[arg(long)]
        local_only: bool,
        /// What to remember.
        #[arg(required = true)]
        words: Vec<String>,
    },
    /// Change one entry, or with no number open the memory file in your editor.
    Edit {
        /// The entry's number.
        id: Option<u32>,
        /// Its new text.
        #[arg(long, requires = "id")]
        text: Option<String>,
        /// Keep it from providers that run off this machine.
        #[arg(long, requires = "id", conflicts_with = "shared")]
        local_only: bool,
        /// Let cloud providers see it again.
        #[arg(long, requires = "id")]
        shared: bool,
    },
    /// Approve an entry that waits: its exact text is shown first.
    Approve {
        /// The entry's number.
        id: u32,
        /// The fingerprint of the text that was shown (used by the chat panel).
        #[arg(long)]
        check: Option<String>,
    },
    /// Forget entries by number, or everything with --all.
    Forget {
        /// The entries' numbers.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        ids: Vec<u32>,
        /// Erase all memory. Cannot be undone.
        #[arg(long)]
        all: bool,
        /// Do not ask before erasing everything.
        #[arg(long, requires = "all")]
        yes: bool,
    },
    /// Put the last memory change back.
    Undo,
    /// Print where the memory file is.
    Path,
}

/// Why a memory command did nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    /// The AI may not run now.
    #[error("{0}; memory is neither read nor changed")]
    Paused(Paused),
    /// Anything else, as a sentence.
    #[error("{0}")]
    Failed(String),
}

impl From<StoreError> for CliError {
    fn from(error: StoreError) -> Self {
        // In the user's own terminal the parser's words (which may quote the file) help.
        match &error {
            StoreError::Invalid { detail, .. } => Self::Failed(format!("{error}\n{detail}")),
            _ => Self::Failed(error.to_string()),
        }
    }
}

/// The terminal a command talks through.
pub struct Terminal<'a> {
    /// Where output goes.
    pub out: &'a mut dyn Write,
    /// Asks a yes/no question; `None` when nobody can answer (not a terminal).
    pub confirm: &'a mut dyn FnMut(&str) -> Option<bool>,
    /// Opens the file in the user's editor.
    pub edit: &'a mut dyn FnMut(&Path) -> Result<(), String>,
}

impl Terminal<'_> {
    fn say(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
    }
}

/// The marks shown before an entry's text.
fn marks(entry: &Entry, store: &Store) -> String {
    let mut marks = String::new();
    match held(entry, store.limits()) {
        Some(Held::Unapproved) => marks.push_str("[waits for approval] "),
        Some(Held::Secret(_)) => marks.push_str("[held back: looks like a secret] "),
        Some(Held::TooLong) => marks.push_str("[held back: too long] "),
        None => {}
    }
    if entry.labels.untrusted {
        marks.push_str("[may not be your words] ");
    }
    if entry.labels.local_only {
        marks.push_str("[local only] ");
    }
    marks
}

fn list(store: &Store, term: &mut Terminal<'_>) -> Result<(), CliError> {
    let memory = store.load()?;
    if memory.entries.is_empty() {
        term.say("Nothing is remembered.");
        return Ok(());
    }
    // What needs the user's eye first: waiting entries, then text of outside origin.
    let mut entries: Vec<&Entry> = memory.entries.iter().collect();
    entries.sort_by_key(|entry| (entry.approved, !entry.labels.untrusted, entry.id));
    for entry in entries {
        term.say(&format!(
            "{:>4}  {:10}  {:4}  {}{}",
            entry.id,
            entry.day(),
            entry.source.as_str(),
            marks(entry, store),
            entry.text
        ));
    }
    Ok(())
}

fn show(store: &Store, id: u32, term: &mut Terminal<'_>) -> Result<Entry, CliError> {
    let memory = store.load()?;
    let entry = memory.get(id).ok_or(StoreError::NoSuchEntry(id))?;
    term.say(&format!("entry:    {}", entry.id));
    term.say(&format!("text:     {}", entry.text));
    term.say(&format!("saved:    {}", if entry.created.is_empty() { "-" } else { &entry.created }));
    term.say(&format!("source:   {}", entry.source.as_str()));
    term.say(&format!("labels:   {}", entry.labels.names().join(", ")));
    term.say(&format!("approved: {}", if entry.approved { "yes" } else { "no" }));
    let state = match held(entry, store.limits()) {
        None if entry.labels.local_only => "given to the local model only".to_owned(),
        None => "given to whichever provider answers".to_owned(),
        Some(Held::Unapproved) => "not used until you approve it".to_owned(),
        Some(Held::Secret(kind)) => format!("never used: it looks like {kind}"),
        Some(Held::TooLong) => "never used: it is too long".to_owned(),
    };
    term.say(&format!("use:      {state}"));
    Ok(entry.clone())
}

fn edit_file(store: &Store, term: &mut Terminal<'_>, now: DateTime<Utc>) -> Result<(), CliError> {
    if store.load().is_ok_and(|memory| memory.entries.is_empty()) && !store.path().exists() {
        // Something to open: an empty, valid file.
        let placeholder = Origin {
            source: Source::Cli,
            labels: Labels::PRIVATE,
            approved: true,
        };
        let first = store.add("(placeholder)", placeholder, now)?;
        store.forget(&[first.entry.id], now)?;
    }
    (term.edit)(&store.path()).map_err(CliError::Failed)?;
    let memory = store.load()?;
    let waiting: Vec<String> = memory
        .entries
        .iter()
        .filter(|entry| !entry.approved)
        .map(|entry| entry.id.to_string())
        .collect();
    term.say(&format!("The file is fine: {} entries.", memory.entries.len()));
    if !waiting.is_empty() {
        term.say(&format!(
            "Waiting for approval (`trellis-ai memory approve N`): {}",
            waiting.join(", ")
        ));
    }
    Ok(())
}

fn approve(
    store: &Store,
    id: u32,
    check: Option<String>,
    term: &mut Terminal<'_>,
    now: DateTime<Utc>,
) -> Result<(), CliError> {
    let check = if let Some(check) = check {
        check
    } else {
        let entry = show(store, id, term)?;
        if entry.approved {
            term.say("It is already approved.");
            return Ok(());
        }
        match (term.confirm)("Use this exact text from now on? [y/N] ") {
            Some(true) => entry.check(),
            Some(false) => return Err(CliError::Failed("not approved".to_owned())),
            None => {
                return Err(CliError::Failed(
                    "approving needs a terminal to ask in".to_owned(),
                ));
            }
        }
    };
    let entry = store.approve(id, &check, now)?;
    term.say(&format!("Approved entry {}: {}", entry.id, entry.text));
    Ok(())
}

fn forget_all(store: &Store, yes: bool, term: &mut Terminal<'_>) -> Result<(), CliError> {
    let sure = yes
        || (term.confirm)("Erase everything that is remembered? This cannot be undone. [y/N] ")
            .ok_or_else(|| {
                CliError::Failed("erasing everything needs --yes when nobody can be asked".into())
            })?;
    if !sure {
        return Err(CliError::Failed("nothing was erased".to_owned()));
    }
    store.forget_all(&Sent::files())?;
    term.say("Everything is forgotten.");
    Ok(())
}

/// Runs one memory command.
///
/// # Errors
/// [`CliError::Paused`] during Privacy Blackout or lock (nothing is touched then), else
/// [`CliError::Failed`] with the reason.
pub fn run(
    command: MemoryCommand,
    store: &Store,
    watch: &Watch,
    term: &mut Terminal<'_>,
    now: DateTime<Utc>,
) -> Result<(), CliError> {
    watch.check().map_err(CliError::Paused)?;
    match command {
        MemoryCommand::List => list(store, term),
        MemoryCommand::Show { id } => show(store, id, term).map(|_| ()),
        MemoryCommand::Path => {
            term.say(&store.path().display().to_string());
            Ok(())
        }
        MemoryCommand::Add { local_only, words } => {
            let origin = Origin {
                source: Source::Cli,
                labels: Labels {
                    local_only,
                    ..Labels::PRIVATE
                },
                approved: true,
            };
            let saved = store.add(&words.join(" "), origin, now)?;
            let verb = if saved.merged { "Updated" } else { "Remembered as" };
            term.say(&format!("{verb} entry {}: {}", saved.entry.id, saved.entry.text));
            Ok(())
        }
        MemoryCommand::Edit { id: None, .. } => edit_file(store, term, now),
        MemoryCommand::Edit {
            id: Some(id),
            text,
            local_only,
            shared,
        } => {
            let edit = Edit {
                text: text.as_deref(),
                local_only: local_only.then_some(true).or(shared.then_some(false)),
            };
            if edit == Edit::default() {
                return Err(CliError::Failed(
                    "say what to change: --text, --local-only or --shared".to_owned(),
                ));
            }
            let entry = store.edit(id, edit, now)?;
            term.say(&format!("Entry {} now: {}{}", entry.id, marks(&entry, store), entry.text));
            Ok(())
        }
        MemoryCommand::Approve { id, check } => approve(store, id, check, term, now),
        MemoryCommand::Forget { all: true, yes, .. } => forget_all(store, yes, term),
        MemoryCommand::Forget { ids, .. } => {
            for entry in store.forget(&ids, now)? {
                term.say(&format!("Forgot entry {}: {}", entry.id, entry.text));
            }
            Ok(())
        }
        MemoryCommand::Undo => {
            match store.undo(now)? {
                Undone::Unsaved(entry) => {
                    term.say(&format!("Undone: entry {} is forgotten again.", entry.id));
                }
                Undone::Restored(entries) => {
                    let ids: Vec<String> = entries.iter().map(|e| e.id.to_string()).collect();
                    term.say(&format!("Undone: entry {} is back as it was.", ids.join(", ")));
                }
            }
            Ok(())
        }
    }
}
