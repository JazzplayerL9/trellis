//! The list of what was copied: plain data and its rules, without Wayland.
//!
//! Newest first. The main use is to walk through copied commands and to clear the list often,
//! so the rules are about exactly that:
//!
//! - **The same copy twice is one entry**, moved to the top ([`History::add`]).
//! - **Walking does not reorder.** While the user steps through the list ([`History::step`]),
//!   nothing moves; only the entry taken at the end goes to the top ([`History::take`]), and
//!   calling it off leaves everything as it was ([`History::cancel`]). Klipper reorders at
//!   every step, which makes the list jump under the user's eyes.
//! - **Clearing asks nothing** and overwrites what it drops ([`History::clear`]); pinned
//!   entries stay.
//! - **Limits:** a number of entries and a number of bytes; the oldest unpinned entries go
//!   first. A new entry too big for the list by itself is not kept at all.
//!
//! What is shown of an entry ([`Entry::listed`]) is cut short here, so that a surface that
//! draws the list never holds more of a copy than it shows.

use trellis_proto::clipboard_config::DEFAULT_CLIPBOARD_ENTRIES;

use crate::entry::Entry;

/// How many entries the list holds unless told otherwise.
pub const DEFAULT_ENTRIES: usize = DEFAULT_CLIPBOARD_ENTRIES as usize;

/// How many bytes the list holds unless told otherwise, all entries together.
pub const DEFAULT_BYTES: usize = 64 * 1024 * 1024;

/// Which way a step through the list goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// To the entry copied before (down the list).
    Older,
    /// To the entry copied after (up the list).
    Newer,
}

/// How the list was before an entry was taken.
#[derive(Debug, Clone, Copy)]
struct BeforeTake {
    /// Where the entry was.
    at: usize,
    /// Whether the newest entry was the current copy.
    current: bool,
    /// [`History::changes`] right after; with another number it cannot be undone.
    changes: u64,
}

/// The entries, newest first, and where the user is while walking through them.
#[derive(Debug)]
pub struct History {
    entries: Vec<Entry>,
    max_entries: usize,
    max_bytes: usize,
    /// The entry the user is on while walking; `None` when not walking.
    cursor: Option<usize>,
    /// Whether the newest entry is the current copy.
    current: bool,
    /// Goes up with every change of the entries or their order.
    changes: u64,
    /// How to undo the last [`Self::take`].
    before_take: Option<BeforeTake>,
}

impl Default for History {
    fn default() -> Self {
        Self::new(DEFAULT_ENTRIES, DEFAULT_BYTES)
    }
}

impl History {
    /// An empty list for at most `max_entries` entries (at least one) and `max_bytes` bytes.
    #[must_use]
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_entries: max_entries.max(1),
            max_bytes,
            cursor: None,
            current: false,
            changes: 0,
            before_take: None,
        }
    }

    /// Another number after every change of the entries or their order; walking changes none.
    #[must_use]
    pub const fn changes(&self) -> u64 {
        self.changes
    }

    const fn changed(&mut self) {
        self.changes = self.changes.wrapping_add(1);
    }

    /// How many entries are held at most.
    #[must_use]
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Changes how many entries are held at most (at least one); the oldest unpinned go.
    pub fn set_max_entries(&mut self, max_entries: usize) {
        self.max_entries = max_entries.max(1);
        self.trim();
        self.cursor = self.cursor.filter(|at| *at < self.entries.len());
    }

    /// Puts a new copy on top. An entry with the same content is replaced by it (and its pin
    /// is kept), so the same copy twice is one entry, moved up. Then the limits are applied.
    ///
    /// A walk that is going on stays on the entry it is on, wherever that moved to.
    pub fn add(&mut self, mut entry: Entry) {
        // Even one that is not kept is newer than all that are.
        self.current = false;
        if entry.bytes() > self.max_bytes {
            return;
        }
        let on = self
            .cursor
            .and_then(|at| self.entries.get(at))
            .map(Entry::id);
        if let Some(at) = self.entries.iter().position(|old| old.same_copy(&entry)) {
            let old = self.entries.remove(at);
            entry.set_pinned(old.pinned());
            entry.keep_id_of(&old);
        }
        self.entries.insert(0, entry);
        self.changed();
        self.current = true;
        self.trim();
        self.cursor = on.and_then(|id| self.entries.iter().position(|entry| entry.id() == id));
    }

    /// Drops the oldest unpinned entries until the limits hold. The newest entry is never
    /// dropped for the sake of older ones; pinned entries only count.
    fn trim(&mut self) {
        loop {
            let bytes: usize = self.entries.iter().map(Entry::bytes).sum();
            if self.entries.len() <= self.max_entries && bytes <= self.max_bytes {
                return;
            }
            let Some(oldest) = self
                .entries
                .iter()
                .enumerate()
                .skip(1)
                .rev()
                .find(|(_, entry)| !entry.pinned())
                .map(|(at, _)| at)
            else {
                return;
            };
            drop(self.entries.remove(oldest));
            self.changed();
        }
    }

    /// The newest entry.
    #[must_use]
    pub fn top(&self) -> Option<&Entry> {
        self.entries.first()
    }

    /// The entry that is the current copy, the one to offer when the clipboard goes empty.
    ///
    /// `None` after a copy that was not kept (a password, or one that never arrived): an
    /// older entry never comes back in its place. This is part of the list, so that it holds
    /// across connections too.
    #[must_use]
    pub fn current(&self) -> Option<&Entry> {
        self.top().filter(|_| self.current)
    }

    /// A newer copy was made that is not (yet) in the list: no entry is current any more.
    pub const fn set_all_past(&mut self) {
        self.current = false;
    }

    /// The entries, newest first.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// How many entries there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there is no entry.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Where the user is while walking through the list.
    #[must_use]
    pub const fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// One step through the list, around the ends. The first step [`Step::Older`] goes to
    /// the entry before the current copy (the second one), as that is what one wants back, or
    /// to the newest if the clipboard holds something else (a password, or nothing);
    /// the first step [`Step::Newer`] goes to the oldest. Nothing is reordered. Returns
    /// where the user is now, `None` for an empty list.
    pub fn step(&mut self, step: Step) -> Option<usize> {
        let len = self.entries.len();
        if len == 0 {
            self.cursor = None;
            return None;
        }
        let last = len.saturating_sub(1);
        let next = match (self.cursor, step) {
            (None, Step::Older) => usize::from(self.current).min(last),
            (None | Some(0), Step::Newer) => last,
            (Some(at), Step::Older) if at >= last => 0,
            (Some(at), Step::Older) => at.saturating_add(1),
            (Some(at), Step::Newer) => at.saturating_sub(1).min(last),
        };
        self.cursor = Some(next);
        self.cursor
    }

    /// Puts the user on the entry `at`, as a click or an arrow key does. Beyond the end is
    /// the last one.
    pub fn go_to(&mut self, at: usize) -> Option<usize> {
        self.cursor = self.entries.len().checked_sub(1).map(|last| at.min(last));
        self.cursor
    }

    /// Puts the user on the entry with this number; `false`, changing nothing, if it is gone.
    pub fn go_to_id(&mut self, id: u64) -> bool {
        let at = self.entries.iter().position(|entry| entry.id() == id);
        self.cursor = at.or(self.cursor);
        at.is_some()
    }

    /// Drops the entry with this number, pinned or not. The user, if on it, is on the one that
    /// takes its place. Returns whether it was the current copy; no entry is that then.
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(at) = self.entries.iter().position(|entry| entry.id() == id) else {
            return false;
        };
        drop(self.entries.remove(at));
        self.changed();
        self.cursor = self.cursor.and_then(|on| {
            let on = if on > at { on.saturating_sub(1) } else { on };
            self.entries.len().checked_sub(1).map(|last| on.min(last))
        });
        at == 0 && std::mem::take(&mut self.current)
    }

    /// The clipboard was cleared on purpose: drops the current copy, if an entry is that.
    pub fn drop_current(&mut self) {
        if let Some(id) = self.current().map(Entry::id) {
            let _ = self.remove(id);
        }
    }

    /// Ends the walk by taking the entry the user is on: it moves to the top and is
    /// returned, to become the current copy. `None` if no walk was going on.
    pub fn take(&mut self) -> Option<&Entry> {
        let at = self.cursor.take()?;
        if at >= self.entries.len() {
            return None;
        }
        let entry = self.entries.remove(at);
        self.entries.insert(0, entry);
        self.changed();
        self.before_take = Some(BeforeTake {
            at,
            current: self.current,
            changes: self.changes,
        });
        self.current = true;
        self.entries.first()
    }

    /// What [`Self::take`] took did not become the clipboard: the entry goes back to its
    /// place, and the current copy is the one from before. If the entries have changed since,
    /// they stay as they are and none is current.
    pub fn undo_take(&mut self) {
        self.current = false;
        let Some(before) = self.before_take.take() else {
            return;
        };
        if before.changes == self.changes && before.at < self.entries.len() {
            let entry = self.entries.remove(0);
            self.entries.insert(before.at, entry);
            self.changed();
            self.current = before.current;
        }
    }

    /// Ends the walk and leaves everything as it was.
    pub const fn cancel(&mut self) {
        self.cursor = None;
    }

    /// Pins or unpins the entry `at`: a pinned entry survives [`Self::clear`] and the limits.
    pub fn set_pinned(&mut self, at: usize, pinned: bool) {
        if let Some(entry) = self.entries.get_mut(at) {
            entry.set_pinned(pinned);
        }
    }

    /// Drops everything, pinned or not; the content is overwritten as it goes. For a session
    /// that is locked with `clear_on_lock`, or a list that is switched off.
    pub fn forget(&mut self) {
        self.entries.clear();
        self.changed();
        self.cursor = None;
        self.current = false;
    }

    /// Drops every entry that is not pinned, the current copy too; their content is
    /// overwritten as they go. Ends a walk. Returns how many were dropped.
    pub fn clear(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(Entry::pinned);
        self.changed();
        self.cursor = None;
        self.current = false;
        before.saturating_sub(self.entries.len())
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;
    use crate::entry::{EntryBuilder, Kind};

    /// Copies `content` as text into `history`.
    fn add(history: &mut History, content: &str) {
        let mut builder = EntryBuilder::default();
        let data = Zeroizing::new(content.as_bytes().to_vec());
        assert!(builder.add("text/plain".to_owned(), Kind::Text, data));
        let entry = builder.finish();
        assert!(entry.is_some(), "text makes an entry");
        if let Some(entry) = entry {
            history.add(entry);
        }
    }

    #[test]
    fn a_choice_that_was_refused_is_undone() {
        for current in [true, false] {
            let mut history = filled(&["one", "two", "three"]);
            if !current {
                history.set_all_past();
            }
            history.go_to(2);
            assert!(history.take().is_some());
            assert_eq!(labels(&history), ["one", "three", "two"]);
            history.undo_take();
            assert_eq!(labels(&history), ["three", "two", "one"]);
            assert_eq!(history.current().is_some(), current);
            history.undo_take();
            assert_eq!(labels(&history), ["three", "two", "one"], "undone twice");
        }
        let mut history = filled(&["one", "two"]);
        history.go_to(1);
        assert!(history.take().is_some());
        add(&mut history, "three");
        history.undo_take();
        assert_eq!(labels(&history), ["three", "one", "two"]);
        assert!(history.current().is_none());
    }

    fn labels(history: &History) -> Vec<String> {
        history
            .entries()
            .iter()
            .map(|entry| entry.listed(40).text)
            .collect()
    }

    fn filled(contents: &[&str]) -> History {
        let mut history = History::default();
        for content in contents {
            add(&mut history, content);
        }
        history
    }

    #[test]
    fn newest_first_and_the_same_copy_twice_is_one_entry_moved_up() {
        let mut history = filled(&["ls", "cd /tmp", "make"]);
        assert_eq!(labels(&history), ["make", "cd /tmp", "ls"]);
        add(&mut history, "ls");
        assert_eq!(labels(&history), ["ls", "make", "cd /tmp"]);
        add(&mut history, "ls");
        assert_eq!(history.len(), 3);
        // Not the same: one more space.
        add(&mut history, "ls ");
        assert_eq!(history.len(), 4);
        // The label says so.
        assert_eq!(labels(&history).first().map(String::as_str), Some("ls·"));
        assert_eq!(history.top().map(Entry::bytes), Some(3));
    }

    #[test]
    fn walking_goes_around_and_reorders_nothing() {
        let mut history = filled(&["a", "b", "c", "d"]);
        let before = labels(&history);
        assert_eq!(history.cursor(), None);
        // The first step back is the copy before the current one.
        assert_eq!(history.step(Step::Older), Some(1));
        assert_eq!(history.step(Step::Older), Some(2));
        assert_eq!(history.step(Step::Older), Some(3));
        assert_eq!(history.step(Step::Older), Some(0));
        assert_eq!(history.step(Step::Newer), Some(3));
        assert_eq!(history.step(Step::Newer), Some(2));
        assert_eq!(labels(&history), before);
        history.cancel();
        assert_eq!(history.cursor(), None);
        assert_eq!(labels(&history), before);
        // Forward first: the oldest.
        assert_eq!(history.step(Step::Newer), Some(3));
    }

    #[test]
    fn walking_a_list_of_one_or_none() {
        let mut history = History::default();
        assert_eq!(history.step(Step::Older), None);
        assert_eq!(history.step(Step::Newer), None);
        assert!(history.take().is_none());
        assert_eq!(history.go_to(3), None);
        add(&mut history, "only");
        assert_eq!(history.step(Step::Older), Some(0));
        assert_eq!(history.step(Step::Older), Some(0));
        assert_eq!(history.step(Step::Newer), Some(0));
        assert_eq!(
            history.take().map(|entry| entry.listed(9).text),
            Some("only".into())
        );
    }

    #[test]
    fn only_the_entry_taken_moves_up() {
        let mut history = filled(&["a", "b", "c", "d"]);
        let _ = history.step(Step::Older);
        let _ = history.step(Step::Older);
        let taken = history.take().map(|entry| entry.listed(9).text);
        assert_eq!(taken, Some("b".into()));
        assert_eq!(labels(&history), ["b", "d", "c", "a"]);
        assert_eq!(history.cursor(), None);
        assert!(history.take().is_none(), "the walk is over");
        assert_eq!(history.go_to(99), Some(3));
        assert_eq!(
            history.take().map(|entry| entry.listed(9).text),
            Some("a".into())
        );
    }

    #[test]
    fn a_copy_made_during_a_walk_does_not_move_the_user_off_their_entry() {
        let mut history = filled(&["a", "b", "c"]);
        let _ = history.step(Step::Older);
        assert_eq!(history.cursor(), Some(1));
        add(&mut history, "new");
        assert_eq!(history.cursor(), Some(2), "still on b");
        // The entry walked to is copied again elsewhere: it is on top now, and so is the user.
        add(&mut history, "b");
        assert_eq!(history.cursor(), Some(0));
        assert_eq!(labels(&history), ["b", "new", "c", "a"]);
    }

    #[test]
    fn the_first_step_goes_to_the_newest_if_something_else_was_copied_since() {
        let mut history = filled(&["a", "b"]);
        history.set_all_past();
        assert_eq!(history.step(Step::Older), Some(0));
        assert_eq!(history.step(Step::Older), Some(1));
    }

    #[test]
    fn one_entry_can_be_dropped_and_the_user_stays_close() {
        let mut history = filled(&["a", "b", "c", "d"]);
        let id = |history: &History, at: usize| history.entries().get(at).map_or(0, Entry::id);
        assert!(history.go_to_id(id(&history, 1)));
        // The one the user is on: the next takes its place.
        assert!(!history.remove(id(&history, 1)));
        assert_eq!(
            (labels(&history), history.cursor()),
            (vec!["d".into(), "b".into(), "a".into()], Some(1))
        );
        // One above it, which is the current copy.
        assert!(history.current().is_some());
        assert!(history.remove(id(&history, 0)));
        assert_eq!(
            (labels(&history), history.cursor()),
            (vec!["b".into(), "a".into()], Some(0))
        );
        assert!(
            history.current().is_none(),
            "the next one does not become current"
        );
        assert!(!history.remove(id(&history, 0)));
        assert!(!history.remove(12_345_678_901));
        assert!(!history.go_to_id(12_345_678_901));
        assert_eq!(history.cursor(), Some(0));
        assert!(!history.remove(id(&history, 0)));
        assert_eq!((history.len(), history.cursor()), (0, None));
    }

    #[test]
    fn a_clear_on_purpose_drops_the_current_copy_and_no_other() {
        let mut history = filled(&["a", "b"]);
        history.drop_current();
        assert_eq!(labels(&history), ["a"]);
        history.drop_current();
        assert_eq!(labels(&history), ["a"], "it is not the current copy");
    }

    #[test]
    fn a_smaller_list_drops_the_oldest_and_changes_are_counted() {
        let mut history = filled(&["a", "b", "c"]);
        let before = history.changes();
        let _ = history.go_to(2);
        history.set_all_past();
        assert_eq!(history.changes(), before, "nothing in the list changed");
        history.set_max_entries(2);
        assert_eq!(
            (labels(&history), history.cursor()),
            (vec!["c".into(), "b".into()], None)
        );
        assert_ne!(history.changes(), before);
        history.set_max_entries(0);
        assert_eq!(labels(&history), ["c"]);
        let mut last = history.changes();
        for change in [
            (|h| add(h, "c")) as fn(&mut History),
            |h| {
                let _ = h.go_to(0);
                let _ = h.take();
            },
            |h| {
                let top = h.top().map_or(0, Entry::id);
                let _ = h.remove(top);
            },
            History::forget,
            |h| {
                h.clear();
            },
        ] {
            change(&mut history);
            assert_ne!(history.changes(), last);
            last = history.changes();
        }
    }

    #[test]
    fn clearing_drops_all_but_the_pinned_and_asks_nothing() {
        let mut history = filled(&["a", "keep me", "c"]);
        history.set_pinned(1, true);
        history.set_pinned(99, true);
        let _ = history.step(Step::Older);
        assert_eq!(history.clear(), 2);
        assert_eq!(labels(&history), ["keep me"]);
        assert_eq!(history.cursor(), None);
        assert_eq!(history.clear(), 0);
        history.set_pinned(0, false);
        assert_eq!(history.clear(), 1);
        assert!(history.is_empty());
        assert!(history.top().is_none());
    }

    #[test]
    fn a_pin_survives_the_same_copy_coming_again() {
        let mut history = filled(&["a", "b"]);
        history.set_pinned(1, true);
        add(&mut history, "a");
        assert_eq!(history.clear(), 1);
        assert_eq!(labels(&history), ["a"]);
    }

    #[test]
    fn the_oldest_unpinned_go_first_when_the_list_is_full() {
        let mut history = History::new(3, 1000);
        for content in ["a", "b", "c"] {
            add(&mut history, content);
        }
        history.set_pinned(2, true);
        add(&mut history, "d");
        assert_eq!(
            labels(&history),
            ["d", "c", "a"],
            "b was the oldest unpinned"
        );
        add(&mut history, "e");
        assert_eq!(labels(&history), ["e", "d", "a"]);

        // By bytes: ten of them fit, the newest always stays.
        let mut history = History::new(100, 10);
        add(&mut history, "12345");
        add(&mut history, "abcde");
        assert_eq!(history.len(), 2);
        add(&mut history, "x");
        assert_eq!(labels(&history), ["x", "abcde"]);
        add(&mut history, "this is too big");
        assert_eq!(
            labels(&history),
            ["x", "abcde"],
            "too big for the list by itself"
        );
        // A list for nothing still holds one entry.
        let mut history = History::new(0, 10);
        add(&mut history, "a");
        add(&mut history, "b");
        assert_eq!(labels(&history), ["b"]);
    }

    #[test]
    fn only_the_newest_copy_is_current_and_only_while_nothing_newer_was_made() {
        let mut history = History::new(3, 100);
        let shape = |history: &History| history.current().map(Entry::bytes);
        assert_eq!(shape(&history), None);
        add(&mut history, "one");
        add(&mut history, "three");
        assert_eq!(shape(&history), Some(5));
        // A password was copied: the older entry is there, but it is not the current copy.
        history.set_all_past();
        assert_eq!(shape(&history), None);
        assert_eq!(history.len(), 2);
        // Taking an entry makes it the current copy.
        history.go_to(1);
        assert!(history.take().is_some());
        assert_eq!(shape(&history), Some(3));
        // A copy too big for the list is newer all the same.
        add(&mut history, &"x".repeat(101));
        assert_eq!(shape(&history), None);
        assert_eq!(history.len(), 2);
        // Clearing leaves none, even with a pinned entry on top.
        add(&mut history, "four");
        history.set_pinned(0, true);
        history.clear();
        assert_eq!((history.len(), shape(&history)), (1, None));
        // Forgetting drops that one too.
        add(&mut history, "five");
        history.go_to(1);
        history.forget();
        assert!(history.is_empty());
        assert_eq!((shape(&history), history.cursor()), (None, None));
    }
}
