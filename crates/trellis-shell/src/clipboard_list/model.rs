//! The entries, what was typed, and where the user is.

use std::collections::HashMap;

use trellis_proto::clipboard_list::{FromWindow, ListEntry, ListPicture, ToWindow};

/// The most characters the filter takes.
const MAX_FILTER: usize = 64;

/// The list as the window knows it.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// `None` until the keeper has sent the list.
    entries: Option<Vec<ListEntry>>,
    pictures: HashMap<u64, ListPicture>,
    /// A sentence to show in place of a list.
    say: Option<String>,
    at: Option<u64>,
    filter: String,
}

impl Model {
    /// A window that only says `sentence`.
    #[must_use]
    pub fn saying(sentence: String) -> Self {
        Self {
            say: Some(sentence),
            ..Self::default()
        }
    }

    /// Whether there is something to draw.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        self.say.is_some() || self.entries.is_some()
    }

    /// The sentence shown in place of the entries, if there are none to show.
    #[must_use]
    pub fn sentence(&self) -> Option<&str> {
        if let Some(say) = &self.say {
            return Some(say);
        }
        if self.entries().is_empty() {
            return Some("Nothing was copied yet.");
        }
        self.shown()
            .next()
            .is_none()
            .then_some("Nothing like that was copied.")
    }

    /// All entries, newest first.
    #[must_use]
    pub fn entries(&self) -> &[ListEntry] {
        self.entries.as_deref().unwrap_or_default()
    }

    /// The small copy of the picture of entry `id`, once it has arrived.
    #[must_use]
    pub fn picture(&self, id: u64) -> Option<&ListPicture> {
        self.pictures.get(&id)
    }

    /// What was typed.
    #[must_use]
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The entries that match what was typed.
    pub fn shown(&self) -> impl Iterator<Item = &ListEntry> {
        let typed = self.filter.to_lowercase();
        let words: Vec<String> = typed.split_whitespace().map(str::to_owned).collect();
        self.entries().iter().filter(move |entry| {
            let text = entry.text.to_lowercase();
            words.iter().all(|word| text.contains(word))
        })
    }

    /// Where the user is among the entries shown.
    #[must_use]
    pub fn at(&self) -> Option<usize> {
        let at = self.at?;
        self.shown().position(|entry| entry.id == at)
    }

    /// Follows the keeper. Returns `true` if the entries changed, and not only the place.
    pub fn hear(&mut self, said: ToWindow) -> bool {
        match said {
            ToWindow::Entries { entries, at } => {
                self.pictures
                    .retain(|id, _| entries.iter().any(|entry| entry.id == *id));
                self.entries = Some(entries);
                self.at = at;
                self.show_the_place();
                true
            }
            ToWindow::At(id) => {
                self.at = Some(id);
                self.show_the_place();
                false
            }
            ToWindow::Picture(picture) => {
                self.pictures.insert(picture.id, picture);
                false
            }
        }
    }

    /// The shortcut walks through all entries: one that is filtered out ends the filter.
    fn show_the_place(&mut self) {
        if self.at.is_some() && self.at().is_none() {
            self.filter.clear();
        }
    }

    /// Goes to the entry shown at `place`, or the last. What to tell the keeper, if the user is
    /// somewhere else now.
    pub fn go_to(&mut self, place: usize) -> Option<FromWindow> {
        let last = self.shown().count().checked_sub(1)?;
        let id = self.shown().nth(place.min(last))?.id;
        (self.at.replace(id) != Some(id)).then_some(FromWindow::At(id))
    }

    /// Goes `by` entries on, towards older ones if positive, and stops at the ends.
    pub fn step(&mut self, by: isize) -> Option<FromWindow> {
        let place = self.at().map_or(0, |at| at.saturating_add_signed(by));
        self.go_to(place)
    }

    /// Adds typed text. Spaces before the first word are dropped.
    pub fn insert(&mut self, text: &str) -> Option<FromWindow> {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            let leading = self.filter.is_empty() && ch.is_whitespace();
            if !leading && self.filter.chars().count() < MAX_FILTER {
                self.filter.push(ch);
            }
        }
        self.filtered()
    }

    /// Takes the last character back, or with `all` everything.
    pub fn delete(&mut self, all: bool) -> Option<FromWindow> {
        if all {
            self.filter.clear();
        } else {
            let _ = self.filter.pop();
        }
        self.filtered()
    }

    /// The user stays on an entry that still matches, else goes to the first that does.
    fn filtered(&mut self) -> Option<FromWindow> {
        if self.at().is_some() {
            return None;
        }
        self.go_to(0)
    }

    /// The entry the user is on, if it is shown.
    fn here(&self) -> Option<u64> {
        self.at.filter(|_| self.at().is_some())
    }

    /// Takes the entry the user is on.
    #[must_use]
    pub fn take(&self) -> Option<FromWindow> {
        self.here().map(FromWindow::Take)
    }

    /// Takes the entry `id`, if it is still there.
    #[must_use]
    pub fn take_this(&self, id: u64) -> Option<FromWindow> {
        let there = self.entries().iter().any(|entry| entry.id == id);
        there.then_some(FromWindow::Take(id))
    }

    /// Drops the entry the user is on.
    #[must_use]
    pub fn remove(&self) -> Option<FromWindow> {
        self.here().map(FromWindow::Remove)
    }

    /// Drops all, if there are any.
    #[must_use]
    pub fn clear(&self) -> Option<FromWindow> {
        (!self.entries().is_empty()).then_some(FromWindow::Clear)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use trellis_proto::clipboard_list::ListKind;

    use super::*;

    pub fn entry(id: u64, text: &str) -> ListEntry {
        ListEntry {
            id,
            text: text.to_owned(),
            lines: 1,
            kind: ListKind::Text,
        }
    }

    /// Entries 1, 2, ... with these texts and the user on the second.
    pub fn list(texts: &[&str]) -> Model {
        let mut model = Model::default();
        let entries: Vec<_> = (1..).zip(texts).map(|(id, text)| entry(id, text)).collect();
        let at = entries.get(1).or_else(|| entries.first()).map(|e| e.id);
        assert!(model.hear(ToWindow::Entries { entries, at }));
        model
    }

    #[test]
    fn moving_stops_at_the_ends_and_tells_only_what_changed() {
        let mut model = list(&["a", "b", "c"]);
        assert_eq!(model.at(), Some(1));
        assert_eq!(model.step(1), Some(FromWindow::At(3)));
        assert_eq!(model.step(1), None);
        assert_eq!(model.step(-100), Some(FromWindow::At(1)));
        assert_eq!(model.step(-1), None);
        assert_eq!(model.go_to(usize::MAX), Some(FromWindow::At(3)));
        assert_eq!(model.take(), Some(FromWindow::Take(3)));
        assert_eq!(model.remove(), Some(FromWindow::Remove(3)));
        assert_eq!(model.take_this(2), Some(FromWindow::Take(2)));
        assert_eq!(model.take_this(4), None);
        assert_eq!(model.clear(), Some(FromWindow::Clear));
    }

    #[test]
    fn typing_shows_what_has_every_word_and_the_user_is_on_one_of_them() {
        let mut model = list(&["git status", "cargo test", "Git push"]);
        assert_eq!(model.insert(" gi"), Some(FromWindow::At(1)));
        assert_eq!(model.filter(), "gi");
        assert_eq!(model.shown().count(), 2);
        assert_eq!(model.insert("t PU"), Some(FromWindow::At(3)));
        assert_eq!(model.at(), Some(0));
        assert_eq!(model.insert("x"), None);
        assert_eq!(
            (model.at(), model.take(), model.remove()),
            (None, None, None)
        );
        assert!(model.sentence().is_some_and(|s| s.contains("like that")));
        assert_eq!(model.delete(false), None, "still on the one from before");
        assert_eq!(model.take(), Some(FromWindow::Take(3)));
        assert_eq!(model.delete(true), None);
        assert_eq!(model.shown().count(), 3);
        // The shortcut leads to an entry that is filtered out.
        assert_eq!(model.insert("cargo"), Some(FromWindow::At(2)));
        assert!(!model.hear(ToWindow::At(3)));
        assert_eq!((model.filter(), model.at()), ("", Some(2)));
    }

    #[test]
    fn there_is_always_something_to_say() {
        let waiting = Model::default();
        assert!(!waiting.is_ready());
        let said = Model::saying("Switched off.".to_owned());
        assert!(said.is_ready());
        assert_eq!(said.sentence(), Some("Switched off."));
        let mut empty = list(&[]);
        assert!(empty.is_ready());
        assert!(empty.sentence().is_some_and(|s| s.contains("yet")));
        assert_eq!(
            (empty.step(1), empty.take(), empty.clear()),
            (None, None, None)
        );
        assert_eq!(list(&["a"]).sentence(), None);
    }

    #[test]
    fn pictures_go_with_their_entries() {
        let mut model = list(&["a", "b"]);
        let picture = ListPicture {
            id: 2,
            width: 1,
            height: 1,
            bgra: vec![0; 4],
        };
        assert!(!model.hear(ToWindow::Picture(picture)));
        assert!(model.picture(2).is_some());
        let entries = vec![entry(1, "a")];
        model.hear(ToWindow::Entries {
            entries,
            at: Some(1),
        });
        assert!(model.picture(2).is_none());
    }
}
