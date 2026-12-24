//! The message box's text broken into lines, and where the cursor is.
//!
//! The box can hold 64 KB and changes with every key, so [`InputLayout`] keeps the breaks it
//! found: after an edit only the lines from just before the change are broken again, and only
//! as far as the cursor and the rows on screen. Where a line breaks depends on the text up to
//! the word that no longer fitted, which lies within the following line; so a line is kept
//! while the line after it ends before the change.

use super::fonts::{BreakRule, Fonts};

/// A line of the message box: a range of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputLine {
    start: usize,
    end: usize,
    /// It ends at a newline or the end of the text, not at a wrap.
    hard: bool,
}

/// The part of the message box on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRows<'t> {
    /// Its rows, at least one.
    pub rows: Vec<&'t str>,
    /// The cursor's row in them.
    pub cursor_row: usize,
    /// The cursor's distance from the left edge.
    pub cursor_x: u32,
}

/// Remembered line breaks of the message box.
#[derive(Debug, Default)]
pub struct InputLayout {
    text: String,
    /// Width and text size the breaks were made for.
    made_for: (u32, u32),
    lines: Vec<InputLine>,
}

impl InputLayout {
    /// The rows to show of `text`: at most `max_rows`, with the cursor's among them.
    pub fn update<'t>(
        &mut self,
        text: &'t str,
        cursor: usize,
        width: u32,
        fonts: &Fonts,
        max_rows: usize,
    ) -> InputRows<'t> {
        self.keep_unchanged(text, (width, fonts.size_px.to_bits()));
        let rule = BreakRule {
            code: false,
            at_spaces: true,
            max: width,
        };
        while let Some(start) = self.next_start()
            && (self.lines.len() < max_rows || start <= cursor)
        {
            self.break_more(start, fonts, rule);
        }
        // At a wrap the cursor belongs to the start of the next line.
        let at = self
            .lines
            .partition_point(|l| l.end < cursor || (l.end == cursor && !l.hard))
            .min(self.lines.len().saturating_sub(1));
        let shown = self.lines.len().clamp(1, max_rows.max(1));
        let first = (at + 1).saturating_sub(shown);
        let line_start = self.lines.get(at).map_or(0, |l| l.start);
        let before = text.get(line_start..cursor).unwrap_or_default();
        InputRows {
            rows: self
                .lines
                .iter()
                .skip(first)
                .take(shown)
                .map(|l| text.get(l.start..l.end).unwrap_or_default())
                .collect(),
            cursor_row: at - first,
            cursor_x: fonts.body.measure(before, fonts.size_px),
        }
    }

    /// Drops the lines a change of the text, width or font can have moved.
    fn keep_unchanged(&mut self, text: &str, made_for: (u32, u32)) {
        if self.made_for != made_for {
            self.made_for = made_for;
            self.lines.clear();
        }
        if self.text != text {
            let same = self
                .text
                .bytes()
                .zip(text.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let before_change = self.lines.partition_point(|l| l.end < same);
            self.lines.truncate(before_change.saturating_sub(1));
            text.clone_into(&mut self.text);
        }
    }

    /// Where the next line starts, or `None` if the whole text is broken.
    fn next_start(&self) -> Option<usize> {
        match self.lines.last() {
            None => Some(0),
            Some(line) if !line.hard => Some(line.end),
            Some(line) => (line.end < self.text.len()).then_some(line.end + 1),
        }
    }

    fn break_more(&mut self, start: usize, fonts: &Fonts, rule: BreakRule) {
        let rest = self.text.get(start..).unwrap_or_default();
        let logical = rest.split('\n').next().unwrap_or_default();
        let mut from = 0;
        for (end, _) in fonts.first_lines(logical, rule).iter() {
            self.lines.push(InputLine {
                start: start + from,
                end: start + end,
                hard: *end == logical.len(),
            });
            from = *end;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::text::{TextError, test_renderer};

    fn fonts() -> Result<Fonts, TextError> {
        let face = Arc::new(test_renderer()?);
        Ok(Fonts::new(Arc::clone(&face), face, 16.0, 1))
    }

    /// Everything, laid out from nothing.
    fn all<'t>(text: &'t str, cursor: usize, width: u32, fonts: &Fonts) -> InputRows<'t> {
        InputLayout::default().update(text, cursor, width, fonts, usize::MAX)
    }

    #[test]
    fn the_input_wraps_and_the_cursor_follows() -> Result<(), TextError> {
        let fonts = fonts()?;
        let empty = all("", 0, 200, &fonts);
        assert_eq!(empty.rows, [""]);
        assert_eq!((empty.cursor_row, empty.cursor_x), (0, 0));

        let two = all("ab\ncd", 3, 200, &fonts);
        assert_eq!(two.rows, ["ab", "cd"]);
        assert_eq!((two.cursor_row, two.cursor_x), (1, 0), "after the newline");
        assert_eq!(all("ab\ncd", 2, 200, &fonts).cursor_row, 0);
        let end = all("ab\n", 3, 200, &fonts);
        assert_eq!((end.rows.len(), end.cursor_row), (2, 1));

        let text = "one two three four five six seven";
        let wrapped = all(text, 0, 90, &fonts);
        assert!(wrapped.rows.len() > 2);
        assert_eq!(wrapped.rows.concat(), text, "nothing lost");
        assert!(
            wrapped.rows.iter().rev().skip(1).all(|l| l.ends_with(' ')),
            "broken at spaces: {:?}",
            wrapped.rows
        );
        // Every cursor position is on exactly one line, at a position that only grows there.
        let mut before = (0, 0);
        for cursor in 0..=text.len() {
            let at = all(text, cursor, 90, &fonts);
            let now = (at.cursor_row, at.cursor_x);
            assert!(cursor == 0 || now > before, "{cursor}: {before:?} {now:?}");
            before = now;
        }
        assert_eq!(before.0 + 1, wrapped.rows.len());
        for width in [0, 1, 3] {
            assert_eq!(all("wide", 4, width, &fonts).rows.concat(), "wide");
        }
        Ok(())
    }

    #[test]
    fn edits_give_the_same_lines_as_starting_over() -> Result<(), TextError> {
        let fonts = fonts()?;
        let mut kept = InputLayout::default();
        let mut text = "some words that wrap a few times\n\nand more of them here ".repeat(8);
        // Deterministic edits all over the text: inserts, deletions and newlines.
        let mut seed = 7_usize;
        for step in 0..300 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) % 2_147_483_648;
            let at = text.floor_char_boundary(seed % (text.len() + 1));
            match step % 4 {
                0 => text.insert_str(at, "xx"),
                1 => text.insert(at, if step % 8 == 1 { '\n' } else { ' ' }),
                2 => text.insert_str(at, "alongerwordhere"),
                _ => {
                    let end = text.ceil_char_boundary((at + 9).min(text.len()));
                    text.replace_range(at..end, "");
                }
            }
            let width = if step < 200 { 120 } else { 75 };
            for rows in [8, usize::MAX] {
                let got = kept.update(&text, at.min(text.len()), width, &fonts, rows);
                let want =
                    InputLayout::default().update(&text, at.min(text.len()), width, &fonts, rows);
                assert_eq!(got, want, "step {step}");
            }
        }
        Ok(())
    }

    #[test]
    fn only_the_lines_needed_are_broken() -> Result<(), TextError> {
        let fonts = fonts()?;
        let text = "word\n".repeat(5_000);
        let mut layout = InputLayout::default();
        let shown = layout.update(&text, 0, 200, &fonts, 8);
        assert_eq!((shown.rows.len(), shown.cursor_row), (8, 0));
        assert_eq!(layout.lines.len(), 8, "the rest waits until it is needed");
        let shown = layout.update(&text, text.len(), 200, &fonts, 8);
        assert_eq!((shown.rows.len(), shown.cursor_row), (8, 7));
        Ok(())
    }
}
