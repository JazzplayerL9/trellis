//! What writing a file would change in it, for the user's card.
//!
//! The card gives the number of lines added and removed and the first few of them, but only
//! lines that can be shown exactly as they are. The rest is counted, never shown altered or cut.
//!
//! The lines are the file's own text, so they may try to speak for Trellis. The card draws them
//! apart from its own words, each behind a mark, and under a label that says whose text it is
//! ([`crate::confirm::ExcerptLine`]). They never become a title, a label or a warning.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::terminal_command::MAX_SPACE_RUN;

/// Most changed lines shown.
pub const MAX_CHANGED_LINES: usize = 4;

/// Longest changed line shown, in characters.
pub const MAX_LINE_CHARS: usize = 100;

/// Deepest indentation shown.
const MAX_INDENT: usize = 16;

/// What writing would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FileChange {
    /// These lines.
    Lines(LineChange),
    /// It cannot be said, for this reason.
    Unseen(Unseen),
}

/// Lines that would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LineChange {
    /// How many are new.
    pub added: u64,
    /// How many go away.
    pub removed: u64,
    /// The first of them, up to one that cannot be shown.
    pub first: Vec<ChangedLine>,
}

/// One line that would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangedLine {
    /// Whether it is new; otherwise it goes away.
    pub added: bool,
    /// Its text, without the line break.
    pub text: String,
}

/// Why it cannot be said what changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Unseen {
    /// One of the two is not text.
    NotText,
    /// They are too large, or differ in too much, to compare, or the old one cannot be read.
    TooLarge,
    /// One of the two holds a private key.
    Secret,
}

impl Unseen {
    /// What the card says about it.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::NotText => "Trellis cannot show what changes: this is not a plain text file.",
            Self::TooLarge => {
                "Trellis cannot show what changes: the files are too large to compare, or not readable."
            }
            Self::Secret => "Trellis does not show what changes: there is a private key in it.",
        }
    }
}

/// Whether `line` is seen as what it is: short printable ASCII, no spaces at its end that
/// nobody sees, and no gap in it. An empty line is fine.
#[must_use]
pub fn is_showable(line: &str) -> bool {
    let text = line.trim_start_matches(' ');
    line.len() <= MAX_LINE_CHARS
        && line.len().saturating_sub(text.len()) <= MAX_INDENT
        && text.bytes().all(|b| matches!(b, b' '..=b'~'))
        && !line.ends_with(' ')
        && !text.contains(&" ".repeat(MAX_SPACE_RUN + 1))
}

impl LineChange {
    fn counted(&self, added: bool) -> u64 {
        let shown = self.first.iter().filter(|line| line.added == added);
        u64::try_from(shown.count()).unwrap_or(u64::MAX)
    }

    /// Whether it can be shown, and its numbers fit its lines.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.first.len() <= MAX_CHANGED_LINES
            && self.first.iter().all(|line| is_showable(&line.text))
            && self.counted(true) <= self.added
            && self.counted(false) <= self.removed
    }

    /// How many changed lines are not in [`Self::first`].
    #[must_use]
    pub fn not_shown(&self) -> u64 {
        self.added
            .saturating_add(self.removed)
            .saturating_sub(self.counted(true))
            .saturating_sub(self.counted(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lines_that_look_like_what_they_are_can_be_shown() {
        let longest = "x".repeat(MAX_LINE_CHARS);
        for good in ["", "a", "        width = 3;", "a    b", &longest] {
            assert!(is_showable(good), "{good:?}");
        }
        let deep = format!("{}a", " ".repeat(MAX_INDENT + 1));
        for bad in [
            "a ",
            " ",
            "\ta",
            "a\r",
            "a     b",
            "m\u{e4}h",
            "a\u{202e}b",
            &deep,
            &format!("{longest}x"),
        ] {
            assert!(!is_showable(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_numbers_have_to_fit_the_lines() {
        let line = |added| ChangedLine {
            added,
            text: "a".to_owned(),
        };
        let change = |added, removed, first| LineChange {
            added,
            removed,
            first,
        };
        let good = change(3, 1, vec![line(false), line(true)]);
        assert!(good.is_valid());
        assert_eq!(good.not_shown(), 2);
        assert!(!change(0, 1, vec![line(true)]).is_valid());
        assert!(!change(9, 0, vec![line(false)]).is_valid());
        assert!(!change(9, 0, vec![line(true); MAX_CHANGED_LINES + 1]).is_valid());
    }
}
