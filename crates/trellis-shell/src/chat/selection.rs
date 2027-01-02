//! Selecting text of the conversation with the mouse, to copy it.
//!
//! A selection is two [`Place`]s in the laid-out text, not on the screen: it stays with its words
//! while the conversation scrolls or a reply grows below it. What is copied is the text as it was
//! written: words that only the width of the panel put on a new line stay on one
//! ([`Reads`](super::layout::Reads)), and labels such as the name of the AI are left out.
//!
//! What is copied is always text that is laid out at that moment, so what the panel hides, while
//! a proposal waits or during Privacy Blackout, cannot be copied either.
//!
//! # Research (Rule #0); see `ATTRIBUTION.md`
//! As terminals, browsers and toolkits agree: press and drag selects, a second click takes the
//! word and a third the paragraph, and dragging on from there goes by words or paragraphs; a click
//! takes the selection away, and `Ctrl+C` copies it.

use super::layout::{Fonts, Line, Reads};

/// A place in the conversation: between two characters of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// The message's id.
    pub message: u64,
    /// Which of its lines, from 0.
    pub line: usize,
    /// How many bytes of [`text_of`] the line are before it.
    pub column: usize,
}

/// What is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// Where it began.
    pub anchor: Place,
    /// Where the pointer is.
    pub head: Place,
}

impl Selection {
    /// Both ends, the upper one first.
    #[must_use]
    pub fn ends(&self) -> (Place, Place) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Nothing is between its ends.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Which bytes of line `line` of message `message`, `length` long, are selected.
    #[must_use]
    pub fn of_line(&self, message: u64, line: usize, length: usize) -> Option<(usize, usize)> {
        let (from, to) = self.ends();
        let here = (message, line);
        if here < (from.message, from.line) || here > (to.message, to.line) {
            return None;
        }
        let start = if here == (from.message, from.line) {
            from.column.min(length)
        } else {
            0
        };
        let end = if here == (to.message, to.line) {
            to.column.min(length)
        } else {
            length
        };
        (start < end).then_some((start, end))
    }
}

/// By what a selection grows while the pointer is dragged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Grain {
    /// Single characters.
    #[default]
    Character,
    /// Whole words, after a double click.
    Word,
    /// Whole lines as they were written, after a triple click.
    Paragraph,
}

impl Grain {
    /// For the `clicks`-th click in quick succession.
    #[must_use]
    pub const fn of_clicks(clicks: u32) -> Self {
        match clicks {
            0 | 1 => Self::Character,
            2 => Self::Word,
            _ => Self::Paragraph,
        }
    }
}

/// The text of `line`, with the spaces between its words.
#[must_use]
pub fn text_of(line: &Line) -> String {
    let mut text = String::new();
    for span in &line.spans {
        text.extend(std::iter::repeat_n(' ', span.spaces));
        text.push_str(&span.text);
    }
    text
}

/// Where column `column` of `line` is, from the left edge of the text.
#[must_use]
pub fn x_of(line: &Line, column: usize, fonts: &Fonts) -> u32 {
    let mut before = 0_usize;
    let mut end = 0;
    for span in &line.spans {
        before = before.saturating_add(span.spaces);
        if column <= before {
            // At the word, or in the spaces before it.
            return if column == before { span.x } else { end };
        }
        let advances = fonts.face(span.code).advances(&span.text, fonts.size_px);
        let inside = column.saturating_sub(before);
        // Each says where a character ends and how far that is from the start of the word.
        let width = advances
            .iter()
            .take_while(|(end, _)| *end <= inside)
            .last()
            .map_or(0.0, |(_, width)| *width);
        end = span.x.saturating_add(rounded(width));
        before = before.saturating_add(span.text.len());
        if column <= before {
            return end;
        }
    }
    end
}

/// The column of `line` nearest to `x`, from the left edge of the text.
#[must_use]
pub fn column_at(line: &Line, x: f64, fonts: &Fonts) -> usize {
    let mut best = (f64::INFINITY, 0);
    let mut before = 0_usize;
    for span in &line.spans {
        before = before.saturating_add(span.spaces);
        let left = f64::from(span.x);
        let mut consider = |left: f64, column: usize| {
            let away = (x - left).abs();
            if away < best.0 {
                best = (away, column);
            }
        };
        consider(left, before);
        let advances = fonts.face(span.code).advances(&span.text, fonts.size_px);
        for (end, width) in advances {
            consider(left + f64::from(width), before.saturating_add(end));
        }
        before = before.saturating_add(span.text.len());
    }
    best.1
}

/// A width in pixels; never negative and far from the limit.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn rounded(width: f32) -> u32 {
    width.round().max(0.0) as u32
}

/// The bytes of the word at `column` of `text`, or of the spaces there.
#[must_use]
pub fn word_at(text: &str, column: usize) -> (usize, usize) {
    let at = text.floor_char_boundary(column);
    // At the end of the text, the last word.
    let under = text.get(at..).and_then(|rest| rest.chars().next());
    let Some(under) = under.or_else(|| text.chars().next_back()) else {
        return (0, 0);
    };
    let other = |c: char| c.is_whitespace() != under.is_whitespace();
    let (head, tail) = text.split_at(at);
    let start = head
        .char_indices()
        .rev()
        .find(|(_, c)| other(*c))
        .map_or(0, |(at, c)| at.saturating_add(c.len_utf8()));
    let end = tail
        .find(other)
        .map_or(text.len(), |after| at.saturating_add(after));
    (start, end)
}

/// Counts clicks in quick succession on one spot.
#[derive(Debug, Default)]
pub struct Clicks {
    last: Option<((f64, f64), u32)>,
    count: u32,
}

impl Clicks {
    /// A press at `at`, in buffer pixels of `scale`, at `time` in milliseconds: the how manieth.
    pub fn press(&mut self, at: (f64, f64), time: u32, scale: f64) -> u32 {
        // The usual limits of the toolkits.
        let again = self.last.is_some_and(|(before, then)| {
            time.wrapping_sub(then) <= 400
                && (at.0 - before.0).hypot(at.1 - before.1) <= 5.0 * scale
        });
        self.count = if again {
            self.count.saturating_add(1)
        } else {
            1
        };
        self.last = Some((at, time));
        self.count
    }
}

/// Puts the selected pieces of lines together again.
#[derive(Debug, Default)]
pub struct Copied {
    text: String,
    begun: bool,
    gap: bool,
}

impl Copied {
    /// The next line in the selection, of which `piece` is selected.
    pub fn add(&mut self, reads: Reads, piece: &str) {
        match reads {
            Reads::Nothing => return,
            Reads::Gap => {
                self.gap = self.begun;
                return;
            }
            _ if !self.begun => {}
            _ if self.gap => self.text.push_str("\n\n"),
            Reads::Line => self.text.push('\n'),
            Reads::AfterSpace => self.text.push(' '),
            Reads::InWord => {}
        }
        self.text.push_str(piece);
        (self.begun, self.gap) = (true, false);
    }

    /// All of it.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_what_is_between_spaces() {
        let text = "run cargo-test now";
        for (column, word) in [
            (0, "run"),
            (5, "cargo-test"),
            (4, "cargo-test"),
            (3, " "),
            (18, "now"),
            (99, "now"),
        ] {
            let (from, to) = word_at(text, column);
            assert_eq!(text.get(from..to), Some(word), "{column}");
        }
        assert_eq!(word_at("", 0), (0, 0));
        // In the middle of a character.
        assert_eq!(word_at("zäh x", 2), (0, 4));
    }

    #[test]
    fn quick_clicks_on_one_spot_count() {
        let mut clicks = Clicks::default();
        assert_eq!(clicks.press((10.0, 10.0), 100, 1.0), 1);
        assert_eq!(clicks.press((12.0, 10.0), 300, 1.0), 2);
        assert_eq!(clicks.press((12.0, 10.0), 500, 1.0), 3);
        assert_eq!(clicks.press((40.0, 10.0), 600, 1.0), 1, "elsewhere");
        assert_eq!(clicks.press((40.0, 10.0), 1100, 1.0), 1, "too late");
    }

    #[test]
    fn lines_are_joined_as_they_were_written() {
        let mut copied = Copied::default();
        for (reads, piece) in [
            (Reads::Gap, ""),
            (Reads::Line, "one"),
            (Reads::AfterSpace, "two"),
            (Reads::InWord, "three"),
            (Reads::Nothing, ""),
            (Reads::Line, "four"),
            (Reads::Gap, ""),
            (Reads::Gap, ""),
            (Reads::Line, "five"),
            (Reads::Gap, ""),
        ] {
            copied.add(reads, piece);
        }
        assert_eq!(copied.into_text(), "one twothree\nfour\n\nfive");
    }

    #[test]
    fn a_selection_covers_the_lines_between_its_ends() {
        let place = |message, line, column| Place {
            message,
            line,
            column,
        };
        // Upwards.
        let selection = Selection {
            anchor: place(2, 1, 4),
            head: place(1, 3, 2),
        };
        assert!(!selection.is_empty());
        assert_eq!(selection.of_line(1, 2, 9), None);
        assert_eq!(selection.of_line(1, 3, 9), Some((2, 9)));
        assert_eq!(selection.of_line(1, 3, 1), None, "the line got shorter");
        assert_eq!(selection.of_line(1, 7, 5), Some((0, 5)));
        assert_eq!(selection.of_line(2, 1, 9), Some((0, 4)));
        assert_eq!(selection.of_line(2, 2, 9), None);
    }
}
