//! Labels: where an entry's text could have come from, and where it may go.
//!
//! Labels are the stable part of the AI data safety plan (web, file and calendar access):
//! every piece of data carries labels **set by the code that produced it, never by a
//! model**, and a later per-conversation ledger in the supervisor decides from them what a
//! conversation may still do. Memory has to carry them from its first version, because a
//! label cannot be added honestly to an entry after the fact.
//!
//! | label | meaning |
//! | :-- | :-- |
//! | `private` | it is about the user or from their machine. Always set for memory |
//! | `untrusted` | someone else could have written or steered the text: it was saved in a conversation that had read window titles, screenshots or other outside text, or it was pasted, or its origin is not known |
//! | `local_only` | it must never be given to a provider that runs off this machine |
//!
//! **Unknown or missing means the most restrictive**: an entry without a `labels` field, or
//! with a label this build does not know, has all three ([`Labels::ALL`]).
//!
//! # The interface for the ledger
//! [`Ledger`] is the whole contract between memory and the (future) supervisor ledger:
//! * [`Ledger::conversation`]: the labels of the conversation a save comes from. Memory
//!   copies them onto the entry and asks for the user's approval when `untrusted` is set.
//! * [`Ledger::memory_given`]: called with the labels of the memory put into a provider's
//!   conversation ([`Labels::given`]), so the ledger can add them to that conversation.
//!
//! Until the supervisor has a ledger, [`AskLedger`] stands in: a small file beside the
//! remembered conversations that `trellis-ai` itself keeps. It is an honest record of what
//! `trellis-ai` saw, not a security boundary (another program running as the user could
//! edit it), and anything it cannot read counts as every label.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::provider::AiProvider;

/// A set of labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<String>", into = "Vec<String>")]
#[allow(clippy::struct_excessive_bools)] // three independent labels, not a state
pub struct Labels {
    /// About the user or from their machine.
    pub private: bool,
    /// Someone else could have written or steered it.
    pub untrusted: bool,
    /// Never to leave this machine.
    pub local_only: bool,
}

impl Default for Labels {
    /// The most restrictive set: what a missing `labels` field means.
    fn default() -> Self {
        Self::ALL
    }
}

impl Labels {
    /// No label: public and the user's own.
    pub const NONE: Self = Self {
        private: false,
        untrusted: false,
        local_only: false,
    };

    /// Private only: what the user's own, approved memory has.
    pub const PRIVATE: Self = Self {
        private: true,
        ..Self::NONE
    };

    /// Private and untrusted: what reading a window title or a screenshot gives.
    pub const OUTSIDE: Self = Self {
        private: true,
        untrusted: true,
        local_only: false,
    };

    /// Every label: what anything unknown has.
    pub const ALL: Self = Self {
        private: true,
        untrusted: true,
        local_only: true,
    };

    /// Both sets together. Labels only ever grow.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self {
            private: self.private || other.private,
            untrusted: self.untrusted || other.untrusted,
            local_only: self.local_only || other.local_only,
        }
    }

    /// The names, as written in the file.
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        [
            (self.private, "private"),
            (self.untrusted, "untrusted"),
            (self.local_only, "local_only"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }

    /// What a conversation gains when an entry with these labels is put into it.
    ///
    /// Memory is always private. An entry the user approved in trusted UI counts as the
    /// user's own text, so its `untrusted` origin is not passed on; one that was not
    /// approved keeps it (such entries are not given to models today at all).
    #[must_use]
    pub const fn given(self, approved: bool) -> Self {
        Self {
            private: true,
            untrusted: self.untrusted && !approved,
            local_only: self.local_only,
        }
    }
}

impl From<Vec<String>> for Labels {
    fn from(names: Vec<String>) -> Self {
        let mut labels = Self::NONE;
        for name in names {
            match name.as_str() {
                "private" => labels.private = true,
                "untrusted" => labels.untrusted = true,
                "local_only" => labels.local_only = true,
                // A label from a newer build: assume the worst.
                _ => return Self::ALL,
            }
        }
        labels
    }
}

impl From<Labels> for Vec<String> {
    fn from(labels: Labels) -> Self {
        labels.names().into_iter().map(str::to_owned).collect()
    }
}

/// The memory given to one provider for one message, as the ledger needs to know it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GivenMemory {
    /// Each entry's number with what it adds to the conversation ([`Labels::given`]).
    pub entries: Vec<(u32, Labels)>,
}

impl GivenMemory {
    /// Everything the conversation gains: nothing when no entry was given.
    #[must_use]
    pub fn labels(&self) -> Labels {
        self.entries
            .iter()
            .fold(Labels::NONE, |all, (_, labels)| all.with(*labels))
    }
}

/// What memory needs from the per-conversation ledger, and tells it (see the module docs).
pub trait Ledger {
    /// The labels of the conversation under way. An implementation that cannot tell must
    /// answer [`Labels::ALL`].
    fn conversation(&self) -> Labels;

    /// Memory was put into `provider`'s conversation.
    fn memory_given(&self, provider: AiProvider, given: &GivenMemory);
}

/// The stand-in ledger `trellis-ai` keeps itself: one file of label names, for all
/// providers' conversations together, removed by `trellis-ai new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskLedger {
    file: PathBuf,
    /// Whether a conversation that began before this file existed may be under way.
    older_conversation: bool,
}

/// The stand-in ledger's file name, in the folder of the remembered conversations.
pub const LEDGER_FILE: &str = "conversation-labels";

impl AskLedger {
    /// The ledger in `dir` (the folder of [`crate::run::SessionStore`]).
    /// `older_conversation` says that some provider has a conversation under way: without a
    /// ledger file, what it has read is unknown.
    #[must_use]
    pub fn new(dir: &Path, older_conversation: bool) -> Self {
        Self {
            file: dir.join(LEDGER_FILE),
            older_conversation,
        }
    }

    /// Adds `labels` to the conversation. A failure to write is logged and otherwise
    /// harmless: the file then reads as it did, or as every label.
    pub fn add(&self, labels: Labels) {
        let now = self.read().with(labels);
        if self.read_file() == Some(now) {
            return;
        }
        let text = format!("{}\n", now.names().join("\n"));
        let tmp = self.file.with_extension("tmp");
        let written = self
            .file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&tmp, text))
            .and_then(|()| std::fs::rename(&tmp, &self.file));
        if let Err(error) = written {
            tracing::warn!(%error, "cannot record the conversation's labels");
        }
    }

    /// Forgets the labels: a new conversation starts clean.
    ///
    /// # Errors
    /// The I/O error if the file exists but cannot be removed.
    pub fn forget(dir: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(dir.join(LEDGER_FILE)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// The file's labels; `None` when there is no file.
    fn read_file(&self) -> Option<Labels> {
        match std::fs::read_to_string(&self.file) {
            Ok(text) if text.len() <= 256 => Some(Labels::from(
                text.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Ok(_) | Err(_) => Some(Labels::ALL),
        }
    }

    fn read(&self) -> Labels {
        self.read_file().unwrap_or(if self.older_conversation {
            Labels::ALL
        } else {
            Labels::NONE
        })
    }
}

impl Ledger for AskLedger {
    fn conversation(&self) -> Labels {
        self.read()
    }

    fn memory_given(&self, _: AiProvider, given: &GivenMemory) {
        let labels = given.labels();
        if labels != Labels::NONE {
            self.add(labels);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::memory::file::tests::{Temp, TestResult};

    /// A ledger that answers `labels` and records what it is told.
    #[derive(Debug, Default)]
    pub struct FakeLedger {
        pub labels: Labels,
        pub given: RefCell<Vec<(AiProvider, GivenMemory)>>,
    }

    impl FakeLedger {
        pub fn with(labels: Labels) -> Self {
            Self {
                labels,
                given: RefCell::default(),
            }
        }
    }

    impl Ledger for FakeLedger {
        fn conversation(&self) -> Labels {
            self.labels
        }
        fn memory_given(&self, provider: AiProvider, given: &GivenMemory) {
            self.given.borrow_mut().push((provider, given.clone()));
        }
    }

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Holder {
        #[serde(default)]
        labels: Labels,
    }

    #[test]
    fn missing_or_unknown_labels_are_the_most_restrictive() -> TestResult {
        assert_eq!(toml::from_str::<Holder>("")?.labels, Labels::ALL);
        assert_eq!(
            toml::from_str::<Holder>("labels = [\"private\", \"sensitive\"]")?.labels,
            Labels::ALL
        );
        assert_eq!(toml::from_str::<Holder>("labels = []")?.labels, Labels::NONE);
        assert_eq!(
            toml::from_str::<Holder>("labels = [\"private\"]")?.labels,
            Labels::PRIVATE
        );
        assert_eq!(
            toml::to_string(&Holder { labels: Labels::OUTSIDE })?,
            "labels = [\"private\", \"untrusted\"]\n"
        );
        assert_eq!(Labels::default(), Labels::ALL);
        Ok(())
    }

    #[test]
    fn labels_only_grow_and_approval_only_clears_untrusted() {
        assert_eq!(Labels::NONE.with(Labels::PRIVATE), Labels::PRIVATE);
        assert_eq!(Labels::OUTSIDE.with(Labels::NONE), Labels::OUTSIDE);
        assert_eq!(Labels::PRIVATE.with(Labels::ALL), Labels::ALL);
        // Given to a model: always private; local-only always travels; untrusted only
        // when the user has not approved the exact text.
        assert_eq!(Labels::NONE.given(true), Labels::PRIVATE);
        assert_eq!(Labels::OUTSIDE.given(true), Labels::PRIVATE);
        assert_eq!(Labels::OUTSIDE.given(false), Labels::OUTSIDE);
        assert_eq!(Labels::ALL.given(true).names(), ["private", "local_only"]);
        let given = GivenMemory {
            entries: vec![(1, Labels::PRIVATE), (2, Labels::ALL.given(true))],
        };
        assert_eq!(given.labels().names(), ["private", "local_only"]);
        assert_eq!(GivenMemory::default().labels(), Labels::NONE);
    }

    #[test]
    fn the_stand_in_ledger_grows_fails_closed_and_starts_clean() -> TestResult {
        let temp = Temp::new("ledger")?;
        let fresh = AskLedger::new(&temp.0, false);
        assert_eq!(fresh.conversation(), Labels::NONE);
        // A conversation from before the ledger: nothing is known about it.
        assert_eq!(AskLedger::new(&temp.0, true).conversation(), Labels::ALL);
        fresh.add(Labels::PRIVATE);
        assert_eq!(AskLedger::new(&temp.0, true).conversation(), Labels::PRIVATE);
        fresh.add(Labels::OUTSIDE);
        fresh.add(Labels::NONE);
        assert_eq!(fresh.conversation(), Labels::OUTSIDE, "labels never shrink");
        fresh.memory_given(
            AiProvider::Local,
            &GivenMemory {
                entries: vec![(4, Labels::ALL.given(true))],
            },
        );
        assert_eq!(fresh.conversation(), Labels::ALL);
        // Junk in the file is every label.
        std::fs::write(temp.0.join(LEDGER_FILE), "private\nwhatever\n")?;
        assert_eq!(fresh.conversation(), Labels::ALL);
        std::fs::write(temp.0.join(LEDGER_FILE), [0xff, 0xfe])?;
        assert_eq!(fresh.conversation(), Labels::ALL);
        AskLedger::forget(&temp.0)?;
        AskLedger::forget(&temp.0)?;
        assert_eq!(fresh.conversation(), Labels::NONE);
        Ok(())
    }
}
