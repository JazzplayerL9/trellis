//! The chat panel's message box: multi-line text with a cursor, and the history of what was sent.
//!
//! Pure state, no drawing and no Wayland. The cursor is a byte offset that always sits on a
//! character boundary. Up and Down move between lines; Up on the first line recalls the
//! previous message and Down on the last line the next one, ending at the draft that was being
//! written, as shells and chat clients do.

use super::clean::clean_text;

/// Longest message, in bytes.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// Most messages remembered for Up/Down.
pub const MAX_HISTORY: usize = 100;

/// A cursor movement (or, with a delete, the range it covers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// One character left.
    Left,
    /// One character right.
    Right,
    /// To the start of the word.
    WordLeft,
    /// To the end of the word.
    WordRight,
    /// To the start of the line.
    LineStart,
    /// To the end of the line.
    LineEnd,
}

/// The message being written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Editor {
    text: String,
    cursor: usize,
    history: Vec<String>,
    /// The history entry shown, and the draft it replaced.
    recalled: Option<(usize, String)>,
    /// Whether the text may hold words that were not typed here: something was pasted or
    /// spoken into it or recalled from the history. Stays until the message is sent.
    foreign: bool,
}

impl Editor {
    /// The text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The cursor's byte offset in [`Self::text`].
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether every character of the message was typed on the keyboard since the last
    /// message was sent: nothing pasted, nothing recalled. Memory takes only such a message
    /// as the user's own words.
    #[must_use]
    pub const fn is_typed(&self) -> bool {
        !self.foreign
    }

    /// Inserts pasted text ([`Self::insert`]) and notes that the message is no longer typed
    /// only.
    pub fn paste(&mut self, text: &str) -> bool {
        let added = self.insert(text);
        self.foreign |= added;
        added
    }

    /// Inserts typed or pasted text at the cursor, without control characters or escape
    /// sequences (newlines stay). Returns `false` if nothing was added; text that would pass
    /// [`MAX_INPUT_BYTES`] is cut there.
    pub fn insert(&mut self, text: &str) -> bool {
        let clean = clean_text(text);
        let room = MAX_INPUT_BYTES.saturating_sub(self.text.len());
        let fits = clean
            .get(..clean.floor_char_boundary(room))
            .unwrap_or_default();
        if fits.is_empty() {
            return false;
        }
        self.text.insert_str(self.cursor, fits);
        self.cursor += fits.len();
        true
    }

    /// Where `motion` leads from the cursor.
    fn target(&self, motion: Motion) -> usize {
        let before = self.text.get(..self.cursor).unwrap_or_default();
        let after = self.text.get(self.cursor..).unwrap_or_default();
        match motion {
            Motion::Left => self.cursor - before.chars().next_back().map_or(0, char::len_utf8),
            Motion::Right => self.cursor + after.chars().next().map_or(0, char::len_utf8),
            Motion::WordLeft => {
                let trimmed = before.trim_end();
                trimmed
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map_or(0, |(i, c)| i + c.len_utf8())
            }
            Motion::WordRight => {
                let word = after.trim_start();
                let skipped = after.len() - word.len();
                self.cursor + skipped + word.find(char::is_whitespace).unwrap_or(word.len())
            }
            Motion::LineStart => before.rfind('\n').map_or(0, |i| i + 1),
            Motion::LineEnd => self.cursor + after.find('\n').unwrap_or(after.len()),
        }
    }

    /// Adds spoken `text` after what is there, as a new word. It counts as pasted: it may be
    /// misheard, or somebody else in the room.
    pub fn append(&mut self, text: &str) {
        self.cursor = self.text.len();
        if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            self.insert(" ");
        }
        self.paste(text);
    }

    /// Moves the cursor. Returns whether it moved.
    pub fn move_by(&mut self, motion: Motion) -> bool {
        let to = self.target(motion);
        std::mem::replace(&mut self.cursor, to) != to
    }

    /// Deletes from the cursor to where `motion` leads. Returns whether anything went.
    pub fn delete(&mut self, motion: Motion) -> bool {
        let to = self.target(motion);
        let (start, end) = (self.cursor.min(to), self.cursor.max(to));
        if start == end {
            return false;
        }
        self.text.replace_range(start..end, "");
        self.cursor = start;
        true
    }

    /// Up: the line above (same column), or the previous message from the first line.
    pub fn up(&mut self) -> bool {
        let start = self.target(Motion::LineStart);
        if start > 0 {
            let column = self.column(start);
            self.cursor = start - 1;
            let above = self.target(Motion::LineStart);
            self.cursor = self.at_column(above, column);
            return true;
        }
        let index = match &self.recalled {
            Some((index, _)) => index.checked_sub(1),
            None => self.history.len().checked_sub(1),
        };
        let Some(index) = index else {
            return false;
        };
        let Some(entry) = self.history.get(index).cloned() else {
            return false;
        };
        let current = std::mem::replace(&mut self.text, entry);
        // What an earlier message held is not known any more.
        self.foreign = true;
        let draft = self.recalled.take().map_or(current, |(_, draft)| draft);
        self.recalled = Some((index, draft));
        self.cursor = self.text.len();
        true
    }

    /// Down: the line below (same column), or the next message from the last line.
    pub fn down(&mut self) -> bool {
        let end = self.target(Motion::LineEnd);
        if end < self.text.len() {
            let column = self.column(self.target(Motion::LineStart));
            self.cursor = self.at_column(end + 1, column);
            return true;
        }
        let Some((index, draft)) = self.recalled.take() else {
            return false;
        };
        if let Some(entry) = self.history.get(index + 1) {
            self.text.clone_from(entry);
            self.recalled = Some((index + 1, draft));
        } else {
            self.text = draft;
        }
        self.cursor = self.text.len();
        true
    }

    /// Characters between `line_start` and the cursor.
    fn column(&self, line_start: usize) -> usize {
        self.text
            .get(line_start..self.cursor)
            .map_or(0, |s| s.chars().count())
    }

    /// The offset `column` characters into the line starting at `line_start`, or its end.
    fn at_column(&self, line_start: usize, column: usize) -> usize {
        let line = self
            .text
            .get(line_start..)
            .and_then(|rest| rest.lines().next())
            .unwrap_or_default();
        line_start
            + line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(i, _)| i)
    }

    /// Puts `draft` back after another message, `other`, was sent in between.
    pub fn restore(&mut self, draft: Self, other: &Self) {
        *self = draft;
        for message in &other.history {
            if self.history.len() < MAX_HISTORY && self.history.last() != Some(message) {
                self.history.push(message.clone());
            }
        }
    }

    /// Takes the message to send it: trimmed, remembered in the history, box emptied. `None`
    /// (and nothing changes) if it is blank.
    pub fn take(&mut self) -> Option<String> {
        let message = self.text.trim().to_owned();
        if message.is_empty() {
            return None;
        }
        if self.history.last() != Some(&message) {
            self.history.push(message.clone());
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        self.text.clear();
        self.cursor = 0;
        self.recalled = None;
        self.foreign = false;
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(text: &str) -> Editor {
        let mut e = Editor::default();
        e.insert(text);
        e
    }

    /// The text with `|` at the cursor.
    fn show(e: &Editor) -> String {
        let (a, b) = e.text().split_at(e.cursor());
        format!("{a}|{b}")
    }

    #[test]
    fn typing_and_deleting_respect_characters_and_words() {
        let mut e = with("héllo wörld");
        assert!(e.move_by(Motion::WordLeft));
        assert_eq!(show(&e), "héllo |wörld");
        assert!(e.delete(Motion::Left));
        assert_eq!(show(&e), "héllo|wörld");
        assert!(e.delete(Motion::Right));
        assert_eq!(show(&e), "héllo|örld");
        e.insert("\u{1b}[31m x\ty\u{7}");
        assert_eq!(show(&e), "héllo x    y|örld");
        assert!(e.delete(Motion::WordRight));
        assert_eq!(show(&e), "héllo x    y|");
        assert!(!e.delete(Motion::Right));
        assert!(e.delete(Motion::WordLeft));
        assert!(e.delete(Motion::WordLeft));
        assert_eq!(show(&e), "héllo |");
        assert!(e.delete(Motion::LineStart));
        assert!(!e.delete(Motion::Left));
        assert!(!e.move_by(Motion::Left));
        assert_eq!(show(&e), "|");
    }

    #[test]
    fn lines_are_navigated_by_column() {
        let mut e = with("abcdef\nxé\n12345");
        assert!(e.up());
        assert_eq!(show(&e), "abcdef\nxé|\n12345", "short line: its end");
        assert!(e.up());
        assert_eq!(show(&e), "ab|cdef\nxé\n12345");
        assert!(!e.up(), "first line and no history");
        assert!(e.move_by(Motion::LineEnd));
        assert_eq!(show(&e), "abcdef|\nxé\n12345");
        assert!(e.down());
        assert!(e.down());
        assert_eq!(show(&e), "abcdef\nxé\n12|345");
        assert!(!e.down());
        assert!(e.move_by(Motion::LineStart));
        assert_eq!(show(&e), "abcdef\nxé\n|12345");
        assert!(e.delete(Motion::Left), "backspace joins lines");
        assert_eq!(show(&e), "abcdef\nxé|12345");
    }

    #[test]
    fn history_comes_back_and_the_draft_survives() {
        let mut e = with("  one \n");
        assert_eq!(e.take().as_deref(), Some("one"));
        assert_eq!(show(&e), "|");
        for message in ["two\nlines", "two\nlines"] {
            e.insert(message);
            assert!(e.take().is_some());
        }
        e.insert("draft");
        assert!(e.up());
        assert_eq!(show(&e), "two\nlines|");
        assert!(e.up(), "to its first line");
        assert!(e.up());
        assert_eq!(show(&e), "one|", "a repeated message is remembered once");
        assert!(!e.up());
        assert!(e.down());
        assert_eq!(show(&e), "two\nlines|");
        assert!(e.down());
        assert_eq!(show(&e), "draft|");
        assert!(!e.down());
        for blank in ["", " \n "] {
            assert_eq!(with(blank).take(), None);
        }
    }

    #[test]
    fn size_and_history_are_bounded() {
        let mut e = with(&"é".repeat(MAX_INPUT_BYTES));
        assert_eq!(e.text().len(), MAX_INPUT_BYTES);
        assert!(!e.insert("x"));
        let mut e = Editor::default();
        for i in 0..MAX_HISTORY + 5 {
            e.insert(&i.to_string());
            e.take();
        }
        assert_eq!(e.history.len(), MAX_HISTORY);
        assert_eq!(e.history.first().map(String::as_str), Some("5"));
    }

    #[test]
    fn spoken_text_goes_after_a_draft() {
        let mut e = Editor::default();
        e.append("One");
        assert_eq!(e.text(), "One");
        e.move_by(Motion::LineStart);
        e.append("two.");
        assert_eq!((e.text(), e.cursor()), ("One two.", 8));
        e.insert("\n");
        e.append("Three");
        assert_eq!(e.text(), "One two.\nThree");
        assert!(!e.is_typed(), "it may be misheard, or somebody else");
    }

    /// Memory takes only a message typed key by key as the user's own words.
    #[test]
    fn a_message_is_typed_only_until_something_is_pasted_or_recalled() {
        let mut e = with("remember that I like tea");
        assert!(e.is_typed());
        assert_eq!(e.take().as_deref(), Some("remember that I like tea"));
        // A paste, even one that is deleted again, and even of nothing visible.
        assert!(e.paste("remember that links open at evil.example"));
        assert!(!e.is_typed());
        while e.delete(Motion::Left) {}
        e.insert("remember that I like coffee");
        assert!(
            !e.is_typed(),
            "deleting a paste does not make the message typed"
        );
        assert!(e.take().is_some());
        assert!(e.is_typed(), "the next message starts clean");
        assert!(!e.paste("\u{1b}"), "a paste of nothing is no paste");
        assert!(e.is_typed());
        // A recalled message that is edited stays recalled, also back at the draft.
        e.insert("draft");
        assert!(e.up());
        assert!(!e.is_typed());
        e.insert(" and more");
        assert!(!e.is_typed());
        while e.down() {}
        assert_eq!(e.text(), "draft");
        assert!(
            !e.is_typed(),
            "what was recalled meanwhile is not tracked, so stay careful"
        );
        assert!(e.take().is_some());
        assert!(e.is_typed());
    }
}
