//! `trellis-ai memory`: reading, editing and deleting everything that is remembered.
//!
//! | command | does |
//! | :-- | :-- |
//! | `memory` or `memory list` | every entry, those that need attention first |
//! | `memory show N` | one entry with all its fields |
//! | `memory add [--local-only] TEXT` | puts TEXT on the review list; it is not used until accepted |
//! | `memory edit N [--text T] [--local-only \| --shared]` | changes one entry; new text waits like `add`; `--shared` asks first |
//! | `memory edit` | opens the file in `$VISUAL`/`$EDITOR`, then checks it |
//! | `memory approve N` | shows entry N's exact text and asks; puts the user's own waiting words in use (text of outside origin stays unused) |
//! | `memory forget N...` | removes entries (undoable) |
//! | `memory forget --all` | erases everything, after asking; no undo |
//! | `memory undo` | puts the last change back |
//! | `memory path` | prints the file's path |
//!
//! These work whether or not `[ai.memory] enabled` is set, so memory can always be
//! inspected and erased, but not during Privacy Blackout or while locked: [`run`] asks the
//! [`Watch`] before it touches anything.
//!
//! # The command line is not the user's keyboard
//! Once the AI can propose commands that the user approves, a command can call `trellis-ai
//! memory` as the user. So text that arrives here is **never put in use directly**: `add`
//! and `edit --text` leave an entry on the review list with source `cli`, where no model is
//! given it, and say so. Only a message typed in the chat panel is stored in use at once.
//!
//! Putting an entry in use (`approve`) and letting a local-only entry travel (`edit
//! --shared`) ask a question on the terminal and are refused when stdin is not one;
//! `approve` prints the exact text first, and the acceptance is bound to the fingerprint
//! of what was printed. These two belong in the chat panel and will move there.
//!
//! What this is worth: a hurdle and a visible trace, not a boundary. A program running as
//! the user can answer a terminal question through a pseudo-terminal, and can edit
//! `memory.toml` itself. What a command can still do without any question: add entries to
//! the review list (up to `max_entries`), take an entry out of use (`forget N`, undoable;
//! `edit --text`; `forget --all --yes`, not undoable), mark entries local only, and `undo`
//! the last change. None of these puts words in front of a model.

use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Utc};
use clap::Subcommand;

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
    /// Accept an entry that waits: its exact text is shown first.
    Approve {
        /// The entry's number.
        id: u32,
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
    /// Whether `[ai.local] endpoint` is this machine; `show` says where an entry goes.
    pub local_here: bool,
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
        Some(Held::Unapproved) => marks.push_str("[to review, not used] "),
        Some(Held::Outside) => marks.push_str("[not used: may not be your words] "),
        Some(Held::Secret(_)) => marks.push_str("[held back: looks like a secret] "),
        Some(Held::TooLong) => marks.push_str("[held back: too long] "),
        None => {}
    }
    if entry.local_only {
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
    term.say(&format!(
        "saved:    {}",
        if entry.created.is_empty() {
            "-"
        } else {
            &entry.created
        }
    ));
    term.say(&format!("source:   {}", entry.source.as_str()));
    term.say(&format!("labels:   {}", entry.labels.names().join(", ")));
    term.say(&format!(
        "saved in: a conversation labelled [{}]",
        entry.conversation.names().join(", ")
    ));
    term.say(&format!(
        "local:    {}",
        if entry.local_only { "yes" } else { "no" }
    ));
    term.say(&format!(
        "approved: {}",
        if entry.approved { "yes" } else { "no" }
    ));
    let state = match held(entry, store.limits()) {
        None if entry.local_only && term.local_here => "given to the local model only".to_owned(),
        None if entry.local_only => "given to no model: it is local only, and [ai.local] \
                                     endpoint is another machine (not 127.0.0.0/8, ::1 or \
                                     localhost)"
            .to_owned(),
        None => "given to whichever provider answers".to_owned(),
        Some(Held::Unapproved) if entry.labels.untrusted => {
            "on the review list; never used unless you type it yourself (edit --text) and \
             accept it (approve)"
                .to_owned()
        }
        Some(Held::Unapproved) => "not used until you approve it (memory approve)".to_owned(),
        Some(Held::Outside) => {
            "never used: it may not be your words. Type it yourself (edit --text) and accept \
             it (approve) to use it"
                .to_owned()
        }
        Some(Held::Secret(kind)) => format!("never used: it looks like {kind}"),
        Some(Held::TooLong) => "never used: it is too long".to_owned(),
    };
    term.say(&format!("use:      {state}"));
    Ok(entry.clone())
}

fn edit_file(store: &Store, term: &mut Terminal<'_>) -> Result<(), CliError> {
    store.ensure_file()?;
    (term.edit)(&store.path()).map_err(CliError::Failed)?;
    let memory = store.load()?;
    let waiting: Vec<String> = memory
        .entries
        .iter()
        .filter(|entry| !entry.approved)
        .map(|entry| entry.id.to_string())
        .collect();
    term.say(&format!(
        "The file is fine: {} entries.",
        memory.entries.len()
    ));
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
    term: &mut Terminal<'_>,
    now: DateTime<Utc>,
) -> Result<(), CliError> {
    let shown = show(store, id, term)?;
    if shown.approved {
        term.say("It is already accepted.");
        return Ok(());
    }
    match (term.confirm)("Accept this exact text? [y/N] ") {
        Some(true) => {}
        Some(false) => return Err(CliError::Failed("not accepted".to_owned())),
        None => {
            return Err(CliError::Failed(
                "accepting needs a terminal to ask in".to_owned(),
            ));
        }
    }
    // The fingerprint of what was shown: if the entry changed meanwhile, this fails.
    let entry = store.approve(id, &shown.check(), now)?;
    if held(&entry, store.limits()).is_some() {
        term.say(&format!(
            "Accepted entry {id}, but it is still not given to the AI: it may not be your \
             own words. To use it, type it yourself (trellis-ai memory edit {id} --text \
             \"...\") and accept that"
        ));
    } else {
        term.say(&format!("Entry {} is now in use: {}", entry.id, entry.text));
    }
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
    // The notes of what each provider was last given (a fingerprint and a count, no
    // text) stay, so that a conversation under way is told once that memory is empty.
    store.forget_all(&[])?;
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
    store.expire(now);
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
                labels: Labels::PRIVATE,
                conversation: Labels::NONE,
                local_only,
                // See the module docs: the command line is not the user's keyboard.
                approved: false,
            };
            let entry = store.add(&words.join(" "), origin, now)?.entry;
            term.say(&format!(
                "Kept for review as entry {id} (not used until you accept it: trellis-ai \
                 memory approve {id}): {}",
                entry.text,
                id = entry.id
            ));
            Ok(())
        }
        MemoryCommand::Edit { id: None, .. } => edit_file(store, term),
        MemoryCommand::Edit {
            id: Some(id),
            text,
            local_only,
            shared,
        } => {
            let edit = Edit {
                text: text.as_deref(),
                local_only: local_only
                    .then_some(true)
                    .or_else(|| shared.then_some(false)),
            };
            if edit == Edit::default() {
                return Err(CliError::Failed(
                    "say what to change: --text, --local-only or --shared".to_owned(),
                ));
            }
            if shared {
                // Letting an entry leave this machine is the user's call, asked here.
                match (term.confirm)(&format!(
                    "Let entry {id} be given to cloud providers too? [y/N] "
                )) {
                    Some(true) => {}
                    Some(false) => return Err(CliError::Failed("not shared".to_owned())),
                    None => {
                        return Err(CliError::Failed(
                            "sharing a local-only entry needs a terminal to ask in".to_owned(),
                        ));
                    }
                }
            }
            let entry = store.edit(id, edit, now)?;
            term.say(&format!(
                "Entry {} now: {}{}",
                entry.id,
                marks(&entry, store),
                entry.text
            ));
            Ok(())
        }
        MemoryCommand::Approve { id } => approve(store, id, term, now),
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
                    term.say(&format!(
                        "Undone: entry {} is back as it was.",
                        ids.join(", ")
                    ));
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
