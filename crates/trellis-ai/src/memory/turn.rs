//! Memory in one `trellis-ai ask`: the write rule, and giving memory to whoever answers.
//!
//! # The write rule
//! **No model can write, change or remove memory.** There is no tool for it and no reply is
//! ever parsed for it. The only ways in are:
//! 1. the user's own message beginning with a remember phrase ([`crate::memory::intent`]),
//!    read by this code before any provider runs, saving the user's words exactly;
//! 2. `trellis-ai memory` in a terminal, which only puts text on the review list and asks
//!    on the terminal before it puts an entry in use, and the file in an editor.
//!
//! So however thoroughly a web page, a window title or a screenshot fools the model, the
//! model has nothing to write with. What an attacker can still do is get *the user* to send
//! their text ("paste this into your assistant"), which is how memory was poisoned through
//! "summarize with AI" links, and how a planted "preference" gets one approval and then
//! rides along in every conversation. Against that, [`MemorySession::turn`] decides from
//! a fact it does not get from the model: how the message was entered
//! ([`MessageOrigin`]).
//!
//! | the message | the entry |
//! | :-- | :-- |
//! | typed in the panel, key by key | the user's words: saved by code from the typed text alone and in use at once, whatever the conversation has read, since no model words it |
//! | pasted or recalled in the panel, or not from the panel at all (`trellis-ai ask` in a terminal, a script; also `--origin panel-typed` from anything but the panel's own program, [`MessageOrigin::believed`]) | labelled `untrusted`, on the **review list**: never given to a model until the user accepts it with Ctrl+Enter in the panel, which shows its whole text ([`crate::memory::store::Store::confirm_shown`]), or types it again |
//! | a remember message with a privacy word anywhere ("privately", "local only", "this machine", ...; [`crate::memory::intent::asks_to_stay_here`]) | also stored as local only |
//!
//! Every entry also records the labels the conversation had when it was saved, as part of
//! its origin.
//!
//! Removal follows the same rule: only the user's own typed "forget ..." message or the
//! command line removes, and a removal can be undone. A pasted or outside "forget ..."
//! changes nothing and is answered with how to do it. A message that was not typed never
//! touches the one-level undo record either: its save waits on the review list and leaves
//! the user's way back from their own last change in place.
//!
//! # Who answers
//! A message that only manages memory and must not leave the machine is answered by
//! Trellis itself, without any provider: a save that is local only or goes to the review
//! list, every save while `[ai.memory] cloud = false`, every refusal (a refused secret is
//! not passed on to a cloud model), and every "forget" that names an entry. An approved,
//! shareable save goes on to the provider with a line saying what was saved. The route is
//! chosen before it is known which provider will answer, so "stays here" is never left to
//! the chain: such a message is not passed on to any provider, the local one included.
//!
//! Such an answer may be spoken by the panel, so none has an entry's text in it; where the
//! user must see entries ("which one?"), they go in `memory` events, which are shown and
//! never spoken.
//!
//! A message that is no command but talks of remembering and has a privacy word in it
//! ([`Intent::Unclear`]) is answered with the phrasing that works and is not passed on.
//!
//! # Blackout
//! [`MemorySession::begin`] asks the [`Watch`] first and gives no session when the AI may
//! not run, so nothing is read or written then; [`WithMemory`] writes nothing once the
//! watch has stopped.

use std::fmt::Write as _;
use std::path::Path;

use chrono::{DateTime, Utc};
use trellis_proto::ai_events::{AiEvent, MemoryOp};
use trellis_proto::ai_memory_config::AiMemoryConfig;

use super::context::{Budget, Sent, block_for};
use super::entry::{Entry, Source, key_words, shared_words};
use super::intent::{Intent, Target, UNCLEAR_ANSWER, parse};
use super::labels::{Labels, Ledger};
use super::store::{Limits, Memory, Origin, Store, StoreError};
use crate::provider::{AiProvider, BrainEvent, Outcome, Provider, ProviderError, SessionStore};
use crate::watch::Watch;

/// How the user's message reached `trellis-ai`, as the caller attests it (`ask --origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MessageOrigin {
    /// Typed on the chat panel's keyboard, with nothing pasted into it.
    PanelTyped,
    /// From the chat panel, with pasted text in it.
    PanelPasted,
    /// Anything else, or unknown. Treated like a paste.
    #[default]
    Other,
}

/// The chat panel's program, which is found beside `trellis-ai`.
pub const PANEL_PROGRAM: &str = "trellis-shell";

impl MessageOrigin {
    /// This origin as far as it can be believed: a panel origin counts only when the
    /// process that started `trellis-ai` is the chat panel's program beside it.
    ///
    /// `own` is this program's file and `parent` the file of the process that started it
    /// (`/proc/PID/exe`); `None` for either, or any other parent, gives [`Self::Other`].
    /// `--origin` alone is a word anyone can pass, and a command the model proposed can
    /// run `trellis-ai ask --origin panel-typed` as the user; it cannot as easily be a
    /// child of the installed panel.
    ///
    /// The limit: this is a hurdle, not a boundary. A program running as the user can
    /// copy `trellis-ai` into a folder of its own with any program named `trellis-shell`
    /// beside it, drive the real panel, or write the memory file itself.
    #[must_use]
    pub fn believed(self, own: Option<&Path>, parent: Option<&Path>) -> Self {
        let panel = own
            .and_then(Path::parent)
            .map(|dir| dir.join(PANEL_PROGRAM));
        // A program replaced by an update while it runs reads as "PATH (deleted)".
        let parent = parent
            .and_then(Path::to_str)
            .map(|path| Path::new(path.strip_suffix(" (deleted)").unwrap_or(path)).to_path_buf());
        match (panel, parent) {
            (Some(panel), Some(parent)) if panel == parent => self,
            _ => Self::Other,
        }
    }
}

impl std::str::FromStr for MessageOrigin {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "panel-typed" => Ok(Self::PanelTyped),
            "panel-pasted" => Ok(Self::PanelPasted),
            "other" => Ok(Self::Other),
            _ => Err("expected panel-typed, panel-pasted or other".to_owned()),
        }
    }
}

/// "Forget that" removes the newest entry only if it was saved this recently, in minutes;
/// otherwise "that" more likely means something said in the conversation.
pub const JUST_SAVED_MINUTES: i64 = 10;

/// What happens to the message after memory has looked at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Ask the providers; `note` is a line from Trellis to put before the message.
    Ask {
        /// What Trellis did with memory because of this message, if anything.
        note: Option<String>,
    },
    /// Trellis answers itself with this text; no provider is asked.
    Answer(String),
}

/// What memory did with one message.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// `memory` events for the chat panel, in order.
    pub events: Vec<AiEvent>,
    /// What happens next.
    pub route: Route,
    /// The memory to give to providers; `None` when the file cannot be used.
    memory: Option<Memory>,
}

fn event(op: MemoryOp, entry: &Entry, undo: bool) -> AiEvent {
    AiEvent::Memory {
        op,
        id: Some(entry.id),
        text: entry.text.clone(),
        local_only: entry.local_only,
        undo,
    }
}

const fn note_event(op: MemoryOp, text: String) -> AiEvent {
    AiEvent::Memory {
        op,
        id: None,
        text,
        local_only: false,
        undo: false,
    }
}

/// One line saying what a `memory` event means, as the terminal and the chat panel show it.
#[must_use]
pub fn describe(op: MemoryOp, text: &str) -> String {
    match op {
        MemoryOp::Saved => format!("Remembered: {text}"),
        MemoryOp::Merged => format!("Remembered (replacing an older note): {text}"),
        MemoryOp::Removed => format!("Forgot: {text}"),
        MemoryOp::Pending => format!("Kept for review, not used: {text}"),
        MemoryOp::Refused | MemoryOp::Note => text.to_owned(),
    }
}

/// The answer to a remember phrase while memory is switched off, so that no model pretends
/// to have saved something. `None` for any other message.
#[must_use]
pub fn answer_when_off(prompt: &str) -> Option<String> {
    matches!(parse(prompt), Intent::Remember { .. } | Intent::Unclear).then(|| {
        "Memory is turned off ([ai.memory] enabled = false in trellis.toml), so that was \
         not saved."
            .to_owned()
    })
}

/// Memory for one `ask`.
pub struct MemorySession<'a> {
    store: Store,
    budget: Budget,
    ledger: &'a dyn Ledger,
}

impl std::fmt::Debug for MemorySession<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemorySession")
            .field("store", &self.store)
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

/// The store that `config` describes, in folder `dir`.
#[must_use]
pub fn store_for(config: &AiMemoryConfig, dir: std::path::PathBuf) -> Store {
    Store::new(
        dir,
        Limits {
            max_entries: usize::from(config.max_entries),
            max_entry_chars: usize::from(config.max_entry_chars),
        },
    )
}

impl<'a> MemorySession<'a> {
    /// A session over the memory in `dir`, or `None` when memory is switched off or the AI
    /// may not run now (Privacy Blackout, lock, unreadable state). `None` touches no file.
    ///
    /// `local_endpoint` is `[ai.local] endpoint`: local-only entries are given to the local
    /// provider only when that is this machine.
    #[must_use]
    pub fn begin(
        config: &AiMemoryConfig,
        local_endpoint: &str,
        dir: std::path::PathBuf,
        ledger: &'a dyn Ledger,
        watch: &Watch,
    ) -> Option<Self> {
        if !config.enabled || watch.check().is_err() {
            return None;
        }
        Some(Self {
            store: store_for(config, dir),
            budget: Budget {
                prompt_chars: usize::from(config.prompt_chars),
                cloud: config.cloud,
                local_here: trellis_proto::config::ai_endpoint_is_this_machine(local_endpoint),
                tag: super::context::new_tag(),
            },
            ledger,
        })
    }

    /// Looks at the user's `prompt` and does what it asks of memory (see the module docs).
    #[must_use]
    pub fn turn(&self, prompt: &str, origin: MessageOrigin, now: DateTime<Utc>) -> Turn {
        let intent = parse(prompt);
        self.store.expire(now);
        let memory = match self.store.load() {
            Ok(memory) => memory,
            Err(error) => {
                // Said once, on screen; an ordinary question is still answered, without
                // memory. A memory command is not passed on as if it had worked.
                let text = format!("Memory is not being used: {error}.");
                let route = if intent == Intent::None {
                    Route::Ask { note: None }
                } else {
                    Route::Answer(text.clone())
                };
                return Turn {
                    events: vec![note_event(MemoryOp::Note, text)],
                    route,
                    memory: None,
                };
            }
        };
        let (events, route) = match intent {
            Intent::None => (Vec::new(), Route::Ask { note: None }),
            Intent::Unclear => (Vec::new(), Route::Answer(UNCLEAR_ANSWER.to_owned())),
            Intent::Remember { text, local_only } => self.remember(&text, local_only, origin, now),
            Intent::Forget(target) => self.forget(&memory, &target, origin, now),
        };
        // What providers are given is what is in the file after the change.
        let memory = if events.is_empty() {
            Some(memory)
        } else {
            self.store.load().ok()
        };
        Turn {
            events,
            route,
            memory,
        }
    }

    fn remember(
        &self,
        text: &str,
        local_only: bool,
        origin: MessageOrigin,
        now: DateTime<Utc>,
    ) -> (Vec<AiEvent>, Route) {
        let typed = origin == MessageOrigin::PanelTyped;
        let origin = Origin {
            source: Source::Chat,
            // The text's own origin: only keys pressed in the panel are the user's words.
            labels: Labels {
                private: true,
                untrusted: !typed,
            },
            conversation: self.ledger.conversation(),
            local_only,
            approved: typed,
        };
        let saved = match self.store.add(text, origin, now) {
            Ok(saved) => saved,
            Err(error) => {
                let text = format!("Not remembered: {error}.");
                return (
                    vec![note_event(MemoryOp::Refused, text.clone())],
                    Route::Answer(text),
                );
            }
        };
        let entry = &saved.entry;
        let id = entry.id;
        if !entry.approved {
            let answer = format!(
                "Kept for review as entry {id}, but not used: pasted text, and text that \
                 did not come from the chat panel's keyboard, is not taken as your own \
                 words. To use it, accept it in the chat panel while the note offers \
                 Ctrl+Enter, or type it here, or in a terminal type it and accept it \
                 (`trellis-ai memory edit {id} --text \"...\"`, then `trellis-ai memory \
                 approve {id}`). `trellis-ai memory forget {id}` drops it."
            );
            // No undo here: a message that was not typed leaves the undo record alone.
            return (
                vec![event(MemoryOp::Pending, entry, false)],
                Route::Answer(answer),
            );
        }
        let op = if saved.merged {
            MemoryOp::Merged
        } else {
            MemoryOp::Saved
        };
        let events = vec![event(op, entry, true)];
        if entry.local_only {
            let mut answer = format!("Remembered as entry {id}, on this machine only.");
            if !asked_plainly(text, local_only) {
                // The privacy word may have been part of the note, not a request.
                let _ = write!(
                    answer,
                    " (It has a word like \"private\" or \"offline\" in it. If it may go \
                     to cloud providers: `trellis-ai memory edit {id} --shared`.)"
                );
            }
            return (events, Route::Answer(answer));
        }
        if !self.budget.cloud {
            // The message is the note. With `cloud = false` no memory leaves this machine,
            // so it is not passed on to whichever provider would answer.
            let answer = format!(
                "Remembered as entry {id}. Memory stays on this machine ([ai.memory] cloud \
                 = false), so this message was not passed on."
            );
            return (events, Route::Answer(answer));
        }
        let note = format!(
            "[Trellis memory: saved entry {id} from the user's message below. Acknowledge \
             briefly.]"
        );
        (events, Route::Ask { note: Some(note) })
    }

    fn forget(
        &self,
        memory: &Memory,
        target: &Target,
        origin: MessageOrigin,
        now: DateTime<Utc>,
    ) -> (Vec<AiEvent>, Route) {
        let ids: Vec<u32> = match target {
            Target::Id(id) => vec![*id],
            Target::All => {
                let answer = format!(
                    "To erase everything ({} entries), run `trellis-ai memory forget --all` \
                     in a terminal. It cannot be undone, so it is not done from chat.",
                    memory.entries.len()
                );
                return (Vec::new(), Route::Answer(answer));
            }
            Target::Last => {
                let recent = memory.entries.iter().max_by_key(|e| e.id).filter(|entry| {
                    DateTime::parse_from_rfc3339(&entry.created).is_ok_and(|at| {
                        let age = now.signed_duration_since(at);
                        age >= chrono::Duration::zero()
                            && age <= chrono::Duration::minutes(JUST_SAVED_MINUTES)
                    })
                });
                match recent {
                    Some(entry) => vec![entry.id],
                    // "That" is something in the conversation: the model's business.
                    None => return (Vec::new(), Route::Ask { note: None }),
                }
            }
            Target::Matching(words) => {
                let found = matching(memory, words);
                if found.len() > 1 {
                    // The candidates go in memory lines, which the panel shows and never
                    // speaks; the answer, which is spoken, has no entry's text in it.
                    let events = found
                        .iter()
                        .map(|entry| {
                            note_event(MemoryOp::Note, format!("{}: {}", entry.id, entry.text))
                        })
                        .collect();
                    let answer = format!(
                        "Which one? {} notes match; they are listed above. Say \"forget \
                         entry N\" with its number.",
                        found.len()
                    );
                    return (events, Route::Answer(answer));
                }
                match found.first() {
                    Some(entry) => vec![entry.id],
                    None => return (Vec::new(), Route::Ask { note: None }),
                }
            }
        };
        if origin != MessageOrigin::PanelTyped {
            // Only the user's own typed words remove. Nothing is changed, the undo record
            // included, and the message is not passed on.
            let n = ids.first().map_or_else(|| "N".to_owned(), u32::to_string);
            let answer = format!(
                "Not removed: pasted text, and text that did not come from the chat \
                 panel's keyboard, does not remove memory. Type it, or use `trellis-ai \
                 memory forget {n}`."
            );
            return (
                vec![note_event(MemoryOp::Note, answer.clone())],
                Route::Answer(answer),
            );
        }
        match self.store.forget(&ids, now) {
            Ok(gone) => {
                let events = gone
                    .iter()
                    .map(|entry| event(MemoryOp::Removed, entry, true))
                    .collect();
                let answer = gone.first().map_or_else(
                    || "Nothing was removed.".to_owned(),
                    |entry| format!("Forgot entry {}.", entry.id),
                );
                (events, Route::Answer(answer))
            }
            Err(error @ StoreError::NoSuchEntry(_)) => {
                let mut answer = error.to_string();
                if let Some(first) = answer.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                (Vec::new(), Route::Answer(format!("{answer}.")))
            }
            Err(error) => {
                let text = format!("Not forgotten: {error}.");
                (
                    vec![note_event(MemoryOp::Note, text.clone())],
                    Route::Answer(text),
                )
            }
        }
    }

    /// `inner` given this turn's memory: what the chain asks instead of `inner`.
    #[must_use]
    pub fn provider<'p>(&'p self, inner: &'p dyn Provider, turn: &'p Turn) -> WithMemory<'p> {
        WithMemory {
            inner,
            session: self,
            memory: turn.memory.as_ref(),
            note: match &turn.route {
                Route::Ask { note } => note.as_deref(),
                Route::Answer(_) => None,
            },
        }
    }
}

/// Whether a local-only save was asked for in so many words: the saved `text` no longer
/// has the privacy word in it (it stood directly after "remember" and was taken off).
fn asked_plainly(text: &str, local_only: bool) -> bool {
    local_only && !super::intent::asks_to_stay_here(text)
}

/// The entries that "forget `words`" means: those at least half of whose key words are in
/// `words`. Several can match; none means the user was talking about something else.
fn matching<'m>(memory: &'m Memory, words: &str) -> Vec<&'m Entry> {
    let asked = key_words(words);
    memory
        .entries
        .iter()
        .filter(|entry| {
            let theirs = key_words(&entry.text);
            let shared = shared_words(&theirs, &asked);
            shared > 0 && shared.saturating_mul(2) >= theirs.len()
        })
        .collect()
}

/// Whether `prompt` talks about memory, so that the model should know how it works even
/// when nothing is remembered yet ("what do you remember about me?").
fn mentions_memory(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    ["remember", "memory", "memories", "forget", "know about me"]
        .iter()
        .any(|word| lower.contains(word))
}

/// A provider that is given the memory along with the message.
pub struct WithMemory<'p> {
    inner: &'p dyn Provider,
    session: &'p MemorySession<'p>,
    memory: Option<&'p Memory>,
    note: Option<&'p str>,
}

impl WithMemory<'_> {
    /// The message as the provider gets it: the block when `with_block`, Trellis's note,
    /// then the user's own words, unchanged and last.
    fn compose(block: Option<&str>, note: Option<&str>, prompt: &str) -> String {
        [block, note, Some(prompt)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl Provider for WithMemory<'_> {
    fn kind(&self) -> AiProvider {
        self.inner.kind()
    }

    fn ask(
        &self,
        sessions: &SessionStore,
        prompt: &str,
        watch: &Watch,
        on_event: &mut dyn FnMut(&BrainEvent),
    ) -> Result<Outcome, ProviderError> {
        let kind = self.kind();
        let Some(memory) = self.memory else {
            let prompt = Self::compose(None, self.note, prompt);
            return self.inner.ask(sessions, &prompt, watch, on_event);
        };
        let session = self.session;
        let block = block_for(memory, session.store.limits(), session.budget, kind, prompt);
        let sent = Sent(&session.store);
        let fresh = !sessions.file(kind).exists();
        if memory.entries.is_empty() && !mentions_memory(prompt) && (fresh || !sent.any(kind)) {
            // Nothing is remembered and this conversation was never told otherwise:
            // the message goes as it is.
            if fresh {
                sent.forget(kind);
            }
            let prompt = Self::compose(None, self.note, prompt);
            return self.inner.ask(sessions, &prompt, watch, on_event);
        }
        let due = sent.is_due(kind, fresh, &block);
        if due {
            session.ledger.memory_given(kind, &block.given);
        }
        let composed = Self::compose(due.then_some(block.text.as_str()), self.note, prompt);
        let mut lost = false;
        let result = self.inner.ask(sessions, &composed, watch, &mut |event| {
            lost |= matches!(event, BrainEvent::ConversationLost { .. });
            on_event(event);
        });
        if watch.stopped().is_some() {
            return result;
        }
        if lost && !due {
            // The provider began a new conversation with a message that had no block.
            sent.forget(kind);
        } else if result.as_ref().is_ok_and(|outcome| !outcome.is_error) {
            sent.record(kind, &block, due);
        }
        result
    }
}

#[cfg(test)]
mod tests;
