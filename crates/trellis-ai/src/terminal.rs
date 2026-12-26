//! Text for a terminal: lines end between words, not in the middle of one.
//!
//! A terminal cuts a line that is too long wherever its last column is. [`Flow`] ends it at the
//! space before instead. It takes a reply in pieces of any size, so it can be shown while it
//! is still being written, and each piece may come with another width.
//!
//! # What is never changed
//! A line break is only ever put where a space was, so what is copied from the terminal works:
//! * a word (a path, a link) stays whole. One wider than the terminal gets lines of its own and
//!   is left to the terminal, which knows on copying that those lines are one;
//! * the same goes for `code between backticks`, spaces included;
//! * code blocks (fenced or indented) and tables pass through as they are.
//!
//! Without a width (a pipe, a file) everything passes through as it is.
//!
//! Widths are those of Unicode's East Asian Width and emoji data (`unicode-width`): an
//! ideograph or an emoji takes two columns, a combining accent none.

use std::io::Write;
use std::os::fd::AsFd;

use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// Columns an indent leaves for the text at least, or else it takes no more than half of them.
const ROOM: usize = 16;

const BLANK: [char; 3] = [' ', '\t', '\r'];

/// How many columns the terminal behind `stream` has now; `None` if it is no terminal.
pub fn columns(stream: impl AsFd) -> Option<usize> {
    let size = rustix::termios::tcgetwinsize(stream).ok()?;
    (size.ws_col > 0).then_some(usize::from(size.ws_col))
}

/// Writes `text` and a line break to `out`, wrapped if that is a terminal. Further lines of a
/// row begin at column `hang`.
pub fn say(mut out: impl Write + AsFd, text: &str, hang: usize) {
    let text = wrap_row(text, hang, columns(&out));
    let _ = writeln!(out, "{text}");
}

/// `text` as rows of plain text for a terminal `width` columns wide.
///
/// Each line of `text` is one row, whose further lines begin at column `hang`. What stands left
/// of that column stays together, as far as the terminal is wide enough.
#[must_use]
pub fn wrap_row(text: &str, hang: usize, width: Option<usize>) -> String {
    let mut flow = Flow {
        row: Some(hang),
        ..Flow::default()
    };
    let mut out = flow.push(text, width);
    out.push_str(&flow.finish(width));
    out
}

/// What the current line of the source is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// Words, to be wrapped.
    Words,
    /// Code or a table.
    AsIs,
}

/// Wraps Markdown as it arrives.
#[derive(Debug, Default)]
pub struct Flow {
    /// Set for plain rows: where their further lines begin.
    row: Option<usize>,
    /// What has arrived of the current line and is not out yet.
    rest: String,
    /// What the current line is, once enough of it is known.
    line: Option<Line>,
    /// Columns filled on the terminal's current line.
    column: usize,
    /// Where further lines of the current line begin.
    hang: usize,
    /// The open code block's fence: its character and length.
    fence: Option<(char, usize)>,
    /// Where the text of the current list item begins.
    item: Option<usize>,
}

impl Flow {
    /// Takes the next piece of the text and returns what can be shown of it. The last word
    /// is held back until it is complete.
    #[must_use]
    pub fn push(&mut self, piece: &str, width: Option<usize>) -> String {
        let Some(width) = width else {
            return std::mem::take(&mut self.rest) + piece;
        };
        let mut out = String::new();
        for part in piece.split_inclusive('\n') {
            if let Some(end) = part.strip_suffix('\n') {
                self.rest.push_str(end);
                self.advance(true, width, &mut out);
                out.push('\n');
                self.line = None;
                self.column = 0;
            } else {
                self.rest.push_str(part);
                self.advance(false, width, &mut out);
            }
        }
        out
    }

    /// The end of the text: returns what was held back.
    #[must_use]
    pub fn finish(&mut self, width: Option<usize>) -> String {
        let Some(width) = width else {
            return std::mem::take(&mut self.rest);
        };
        let mut out = String::new();
        self.advance(true, width, &mut out);
        out
    }

    /// Moves what is ready from `rest` to `out`; everything, if the line is `complete`.
    fn advance(&mut self, complete: bool, width: usize, out: &mut String) {
        if self.line.is_none() {
            self.line = self.recognise(complete);
        }
        match self.line {
            None => {}
            Some(Line::AsIs) => out.push_str(&std::mem::take(&mut self.rest)),
            Some(Line::Words) => self.words(complete, width, out),
        }
    }

    fn words(&mut self, complete: bool, width: usize, out: &mut String) {
        let hang = if self.hang.saturating_add(ROOM) <= width {
            self.hang
        } else {
            self.hang.min(width / 2)
        };
        loop {
            let body = self.rest.trim_start_matches(BLANK);
            let blank = self.rest.len().saturating_sub(body.len());
            if body.is_empty() {
                if complete {
                    self.rest.clear();
                }
                return;
            }
            let Some(end) = word_end(body, complete) else {
                return;
            };
            let word = body.get(..end).unwrap_or(body);
            let wide = word.width();
            let too_wide = wide > width;
            // Text without spaces, such as Chinese, may break anywhere: it starts here.
            let anywhere = too_wide && word.chars().next().and_then(char::width) == Some(2);
            let fits = self.column.saturating_add(blank).saturating_add(wide) <= width;
            // Something always stays before a break: never a list mark on a line of its own.
            if fits || anywhere || self.column <= hang {
                out.extend(std::iter::repeat_n(' ', blank));
                self.column = self.column.saturating_add(blank);
            } else {
                let indent = if hang.saturating_add(wide) > width {
                    0
                } else {
                    hang
                };
                out.push('\n');
                out.extend(std::iter::repeat_n(' ', indent));
                self.column = indent;
            }
            out.push_str(word);
            self.column = self.column.saturating_add(wide);
            self.rest.drain(..blank.saturating_add(end));
        }
    }

    /// What the line in `rest` is; `None` while that depends on what is still to come.
    fn recognise(&mut self, complete: bool) -> Option<Line> {
        if let Some(hang) = self.row {
            self.hang = hang;
            return Some(Line::Words);
        }
        let body = self.rest.trim_start_matches(BLANK);
        let before = self.rest.len().saturating_sub(body.len());
        let indent: usize = self
            .rest
            .chars()
            .take(before)
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let Some(first) = body.chars().next() else {
            return complete.then_some(Line::Words);
        };
        let marks = body.chars().take_while(|c| *c == first).count();
        let after = body.trim_start_matches(first);
        if let Some((mark, length)) = self.fence {
            if first == mark {
                if !complete {
                    return None;
                }
                if marks >= length && after.trim().is_empty() {
                    self.fence = None;
                }
            }
            return Some(Line::AsIs);
        }
        if matches!(first, '`' | '~') {
            if !complete && (marks >= 3 || after.is_empty()) {
                return None;
            }
            // With another backtick after it, it is code within a sentence.
            if marks >= 3 && !(first == '`' && after.contains('`')) {
                self.fence = Some((first, marks));
                return Some(Line::AsIs);
            }
        }
        if first == '|' {
            return Some(Line::AsIs);
        }
        let end = body.find(BLANK);
        if end.is_none() && !complete {
            return None;
        }
        let word = end.and_then(|end| body.get(..end)).unwrap_or(body);
        let text = indent.saturating_add(word.width()).saturating_add(1);
        let list = is_list_mark(word);
        if indent >= self.item.unwrap_or(0).saturating_add(4) && !(list && self.item.is_some()) {
            return Some(Line::AsIs);
        }
        if list {
            self.item = Some(text);
        } else if indent == 0 {
            self.item = None;
        }
        self.hang = if list || word == ">" { text } else { indent };
        Some(Line::Words)
    }
}

/// Whether `word`, at the start of a line, begins a list item.
fn is_list_mark(word: &str) -> bool {
    matches!(word, "-" | "*" | "+" | "•")
        || word
            .strip_suffix(['.', ')'])
            .is_some_and(|n| (1..=9).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
}

/// Where the word at the start of `text` ends. Code between backticks counts as part of a
/// word. `None` if the end has not arrived yet.
fn word_end(text: &str, complete: bool) -> Option<usize> {
    let mut at = 0;
    while let Some(rest) = text.get(at..) {
        let Some(next) = rest.find(|c| c == '`' || BLANK.contains(&c)) else {
            break;
        };
        at = at.saturating_add(next);
        let rest = rest.get(next..).unwrap_or_default();
        let after = rest.trim_start_matches('`');
        let ticks = rest.len().saturating_sub(after.len());
        if ticks == 0 {
            return Some(at);
        }
        at = at.saturating_add(ticks);
        match closing(after, ticks, complete) {
            Closing::At(end) => at = at.saturating_add(end),
            Closing::Never => {}
            Closing::Unknown => return None,
        }
    }
    complete.then_some(text.len())
}

/// Where code that was opened with some backticks ends.
enum Closing {
    /// After this many bytes, closing backticks included.
    At(usize),
    /// It does not: the backticks are just characters.
    Never,
    /// That is still to come.
    Unknown,
}

/// Looks for exactly `ticks` backticks in `text`.
fn closing(text: &str, ticks: usize, complete: bool) -> Closing {
    let mut at = 0;
    while let Some(next) = text.get(at..).and_then(|rest| rest.find('`')) {
        let start = at.saturating_add(next);
        let rest = text.get(start..).unwrap_or_default();
        let run = rest
            .len()
            .saturating_sub(rest.trim_start_matches('`').len());
        at = start.saturating_add(run);
        if run == ticks && (complete || at < text.len()) {
            return Closing::At(at);
        }
    }
    if complete {
        Closing::Never
    } else {
        Closing::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = "Your new monitor is up: CPU is at 38% and memory at 5.2 GB. \
        Right-click it to float it.\n\n\
        - Run `trellis-conjure keep cpu-monitor` to keep it, or edit \
        ~/.config/trellis/sprouts/cpu-monitor.rhai yourself\n\
        12. See https://example.org/a/very/long/link?with=query&and=more for more\n\n\
        ```sh\ncargo run --release --example readme_demo -- --rehearse /tmp/out\n```\n\
        | a | table with a rather long row in it |\n\
        Ein Café in 東京 öffnet um 5 Uhr 👩‍👩‍👧, e\u{301}te\u{301} inclus.\n";

    /// The whole of `text`, in one piece.
    fn wrap(text: &str, width: usize) -> String {
        in_pieces(text, width, usize::MAX)
    }

    /// `text`, `size` characters at a time.
    fn in_pieces(text: &str, width: usize, size: usize) -> String {
        let mut flow = Flow::default();
        let mut out = String::new();
        let mut piece = String::new();
        for (i, c) in text.chars().enumerate() {
            piece.push(c);
            if (i + 1).is_multiple_of(size) {
                out += &flow.push(&std::mem::take(&mut piece), Some(width));
            }
        }
        out += &flow.push(&piece, Some(width));
        out + &flow.finish(Some(width))
    }

    #[test]
    fn a_line_ends_between_words() {
        assert_eq!(wrap("CPU is at 38% CPU", 16), "CPU is at 38%\nCPU");
        assert_eq!(wrap("CPU is at 38% CPU", 17), "CPU is at 38% CPU");
        assert_eq!(wrap("one two\nthree", 80), "one two\nthree");
        assert_eq!(wrap("a  b \n\n  c", 80), "a  b\n\n  c");
        assert_eq!(wrap("aa bb cc", 1), "aa\nbb\ncc");
    }

    #[test]
    fn only_spaces_become_line_breaks_at_any_width() {
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_owned).collect() };
        for width in 1..120 {
            let out = wrap(REPLY, width);
            assert_eq!(words(&out), words(REPLY), "{width}");
            for whole in [
                "`trellis-conjure keep cpu-monitor`",
                "~/.config/trellis/sprouts/cpu-monitor.rhai",
                "https://example.org/a/very/long/link?with=query&and=more",
                "\n```sh\ncargo run --release --example readme_demo -- --rehearse /tmp/out\n```\n",
                "\n| a | table with a rather long row in it |\n",
            ] {
                assert!(out.contains(whole), "{width}: {whole}\n{out}");
            }
            for line in out.lines().filter(|l| l.width() > width) {
                let alone = line.split_whitespace().count() == 1
                    || line.starts_with(['`', '|', '-', '1'])
                    || line.starts_with("cargo")
                    // Text without spaces begins where the line is.
                    || (width < 4 && line.contains(['東', '👩']));
                assert!(alone, "{width}: {line:?} is too wide");
            }
        }
    }

    #[test]
    fn it_does_not_matter_how_the_text_arrives() {
        for width in [1, 7, 20, 33, 64, 100] {
            let whole = wrap(REPLY, width);
            for size in [1, 2, 3, 5, 17] {
                assert_eq!(in_pieces(REPLY, width, size), whole, "{width}, by {size}");
            }
        }
    }

    #[test]
    fn a_word_is_shown_as_soon_as_it_is_complete() {
        let mut flow = Flow::default();
        assert_eq!(flow.push("The ti", Some(20)), "The");
        assert_eq!(flow.push("mer is", Some(20)), " timer");
        assert_eq!(flow.push(" `a b", Some(20)), " is");
        assert_eq!(flow.push("` c", Some(20)), " `a b`");
        assert_eq!(flow.finish(Some(20)), " c");
    }

    #[test]
    fn a_new_width_counts_from_the_next_word_on() {
        let mut flow = Flow::default();
        assert_eq!(flow.push("aaa bbb ccc ", Some(12)), "aaa bbb ccc");
        assert_eq!(flow.push("ddd eee ", Some(7)), "\nddd eee");
        assert_eq!(flow.push("fff ggg hhh ", Some(40)), " fff ggg hhh");
        assert_eq!(flow.push("iii ", Some(5)), "\niii");
    }

    #[test]
    fn width_is_counted_in_columns() {
        // Two ideographs are four columns, an accent of its own none, a family of three two.
        assert_eq!(wrap("東京 abc", 8), "東京 abc");
        assert_eq!(wrap("東京 abc", 7), "東京\nabc");
        assert_eq!(wrap("e\u{301}te\u{301} abc", 7), "e\u{301}te\u{301} abc");
        assert_eq!(wrap("e\u{301}te\u{301} abc", 6), "e\u{301}te\u{301}\nabc");
        assert_eq!(wrap("👩‍👩‍👧 abc", 6), "👩‍👩‍👧 abc");
        assert_eq!(wrap("👩‍👩‍👧 abc", 5), "👩‍👩‍👧\nabc");
        // Text without spaces goes on where it is; the terminal breaks it.
        assert_eq!(wrap("a 東京東京東京 b", 8), "a 東京東京東京\nb");
    }

    #[test]
    fn lists_and_quotes_keep_their_indent() {
        assert_eq!(wrap("- one two three", 10), "- one two\n  three");
        assert_eq!(wrap("10. one two", 8), "10. one\n    two");
        assert_eq!(wrap("- a\n  - bb cc dd", 9), "- a\n  - bb cc\n    dd");
        assert_eq!(wrap("> one two", 6), "> one\n  two");
        assert_eq!(wrap("- /a/long/path b", 9), "- /a/long/path\n  b");
        assert_eq!(wrap("- see /a/long/p b", 9), "- see\n/a/long/p\n  b");
    }

    #[test]
    fn code_blocks_end_where_they_say() {
        let code = "~~~~\na b c d\n~~~\na b c d\n~~~~\n";
        assert_eq!(
            wrap(&format!("{code}a b c d"), 3),
            format!("{code}a b\nc d")
        );
        assert_eq!(wrap("    a b c d", 3), "    a b c d");
        assert_eq!(wrap("- a\n\n    b c d", 7), "- a\n\n    b c\n   d");
        assert_eq!(wrap("- a\n\n      b c d", 7), "- a\n\n      b c d");
        assert_eq!(wrap("```a b``` c d", 9), "```a b```\nc d");
        assert_eq!(
            wrap("a ` b c", 3),
            "a `\nb c",
            "a lone backtick is a character"
        );
        assert_eq!(wrap("``a ` b`` c", 4), "``a ` b``\nc");
    }

    #[test]
    fn nothing_changes_without_a_terminal() -> std::io::Result<()> {
        let mut flow = Flow::default();
        let odd = "a  b \t\r\n```\nx  ";
        assert_eq!(flow.push(odd, None) + &flow.finish(None), odd);
        assert_eq!(wrap_row(odd, 4, None), odd);
        let (read, write) = std::io::pipe()?;
        assert_eq!((columns(read), columns(write)), (None, None));
        Ok(())
    }

    #[test]
    fn rows_continue_under_their_text() {
        let row = "   7  2026-01-02  I like short answers";
        assert_eq!(
            wrap_row(row, 18, Some(36)),
            "   7  2026-01-02  I like short\n                  answers"
        );
        // Too narrow for that: half the width is the most an indent takes.
        assert_eq!(
            wrap_row(row, 18, Some(16)),
            "   7  2026-01-02\n        I like\n        short\n        answers"
        );
        assert_eq!(wrap_row("- a b\n    c d", 0, Some(5)), "- a b\n    c\nd");
    }
}
