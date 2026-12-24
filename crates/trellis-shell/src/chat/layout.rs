//! Breaking messages into lines that fit the panel.
//!
//! All lengths are buffer pixels (already multiplied by the output scale). A message becomes
//! [`Line`]s of positioned words; drawing then only walks the lines that are on screen. Word
//! widths are cached in [`Fonts`], because a reply that is still arriving is laid out again
//! for every piece.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::markdown::{Block, Inline, parse};
use super::model::{Body, Message, Part, Reply, ReplyState};
use crate::text::TextRenderer;

/// Most cached word widths before the cache starts over.
const MAX_CACHED_WIDTHS: usize = 20_000;

/// How many characters of an unbreakable word are looked at to find where it must break.
const BREAK_WINDOW: usize = 512;

/// The panel's fonts at one size.
#[derive(Debug)]
pub struct Fonts {
    /// The theme's font.
    pub body: Arc<TextRenderer>,
    /// A fixed-width font for code.
    pub mono: Arc<TextRenderer>,
    /// Text size in buffer pixels.
    pub size_px: f32,
    /// The output scale.
    pub scale: u32,
    widths: RefCell<HashMap<(bool, String), u32>>,
}

impl Fonts {
    /// Fonts at `size_px` buffer pixels on an output with integer `scale`.
    #[must_use]
    pub fn new(body: Arc<TextRenderer>, mono: Arc<TextRenderer>, size_px: f32, scale: u32) -> Self {
        Self {
            body,
            mono,
            size_px,
            scale,
            widths: RefCell::default(),
        }
    }

    /// `logical` pixels in buffer pixels.
    #[must_use]
    pub const fn px(&self, logical: u32) -> u32 {
        logical.saturating_mul(self.scale)
    }

    /// The renderer for code or for ordinary text.
    #[must_use]
    pub const fn face(&self, code: bool) -> &Arc<TextRenderer> {
        if code { &self.mono } else { &self.body }
    }

    /// Height of one line of text, with a little air.
    #[must_use]
    pub fn line_height(&self) -> u32 {
        let text = self
            .body
            .metrics(self.size_px)
            .height()
            .max(self.mono.metrics(self.size_px).height());
        text.saturating_add(self.px(3))
    }

    /// Width of `text`.
    #[must_use]
    pub fn width(&self, text: &str, code: bool) -> u32 {
        let key = (code, text.to_owned());
        if let Some(width) = self.widths.borrow().get(&key) {
            return *width;
        }
        let width = self.face(code).measure(text, self.size_px);
        let mut widths = self.widths.borrow_mut();
        if widths.len() >= MAX_CACHED_WIDTHS {
            widths.clear();
        }
        widths.insert(key, width);
        width
    }

    /// The longest start of `text` (at least one character) that fits `max` pixels.
    fn head<'t>(&self, text: &'t str, code: bool, max: u32) -> &'t str {
        let ends: Vec<usize> = text
            .char_indices()
            .skip(1)
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .take(BREAK_WINDOW)
            .collect();
        let face = self.face(code);
        let fitting = ends.partition_point(|end| {
            face.measure(text.get(..*end).unwrap_or_default(), self.size_px) <= max
        });
        let end = ends
            .get(fitting.saturating_sub(1))
            .copied()
            .unwrap_or(text.len());
        text.get(..end).unwrap_or(text)
    }
}

/// Which theme colour a word has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    /// Ordinary text.
    #[default]
    Normal,
    /// Secondary text.
    Muted,
    /// Highlighted.
    Accent,
    /// An error.
    Urgent,
}

/// A positioned piece of text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    /// Distance from the text column's left edge.
    pub x: u32,
    /// The text.
    pub text: String,
    /// Drawn bold.
    pub bold: bool,
    /// Drawn in the fixed-width font.
    pub code: bool,
    /// Its colour.
    pub tone: Tone,
}

/// What is painted behind a line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Fill {
    /// Nothing.
    #[default]
    None,
    /// The user's message.
    User,
    /// A code block.
    Code,
}

/// One line of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    /// Its words.
    pub spans: Vec<Span>,
    /// Its height.
    pub height: u32,
    /// What is behind it.
    pub fill: Fill,
    /// Carries the reply's "copy" button at its right end.
    pub copy: bool,
}

/// How a run of text looks.
#[derive(Debug, Clone, Copy, Default)]
struct Style {
    bold: bool,
    code: bool,
    tone: Tone,
}

/// Fills lines with words.
struct Wrapper<'f> {
    fonts: &'f Fonts,
    max: u32,
    indent: u32,
    fill: Fill,
    x: u32,
    line: Vec<Span>,
    out: Vec<Line>,
}

impl<'f> Wrapper<'f> {
    const fn new(fonts: &'f Fonts, max: u32) -> Self {
        Self {
            fonts,
            max,
            indent: 0,
            fill: Fill::None,
            x: 0,
            line: Vec::new(),
            out: Vec::new(),
        }
    }

    fn end_line(&mut self) {
        self.out.push(Line {
            spans: std::mem::take(&mut self.line),
            height: self.fonts.line_height(),
            fill: self.fill,
            copy: false,
        });
        self.x = self.indent;
    }

    fn gap(&mut self, logical: u32) {
        self.out.push(Line {
            height: self.fonts.px(logical),
            fill: self.fill,
            ..Line::default()
        });
    }

    fn place(&mut self, text: &str, width: u32, style: Style) {
        self.line.push(Span {
            x: self.x,
            text: text.to_owned(),
            bold: style.bold,
            code: style.code,
            tone: style.tone,
        });
        self.x = self.x.saturating_add(width);
    }

    /// Adds `text`, wrapping between words and inside words that are too long for a line.
    fn text(&mut self, text: &str, style: Style) {
        for (i, segment) in text.split('\n').enumerate() {
            if i > 0 {
                self.end_line();
            }
            let mut rest = segment;
            while !rest.is_empty() {
                let is_space = rest.starts_with(' ');
                let end = rest.find(|c| (c == ' ') != is_space).unwrap_or(rest.len());
                let (token, after) = rest.split_at(end);
                rest = after;
                let extra = if style.bold { self.fonts.scale } else { 0 };
                let width = self.fonts.width(token, style.code).saturating_add(extra);
                if is_space {
                    // Spaces at a wrap disappear; anywhere else they only take room.
                    if self.x.saturating_add(width) <= self.max {
                        self.x = self.x.saturating_add(width);
                    } else if !self.line.is_empty() {
                        self.end_line();
                    }
                } else if self.x.saturating_add(width) <= self.max {
                    self.place(token, width, style);
                } else {
                    if !self.line.is_empty() {
                        self.end_line();
                    }
                    self.long_word(token, style);
                }
            }
        }
    }

    /// Adds a word on a fresh line, breaking it wherever it has to.
    fn long_word(&mut self, word: &str, style: Style) {
        let mut rest = word;
        loop {
            let room = self.max.saturating_sub(self.x);
            let head = self.fonts.head(rest, style.code, room);
            let width = self.fonts.width(head, style.code);
            self.place(head, width, style);
            rest = rest.get(head.len()..).unwrap_or_default();
            if rest.is_empty() {
                return;
            }
            self.end_line();
        }
    }

    fn inlines(&mut self, inlines: &[Inline], bold: bool) {
        for inline in inlines {
            self.text(
                &inline.text,
                Style {
                    bold: bold || inline.bold,
                    code: inline.code,
                    tone: if inline.url {
                        Tone::Muted
                    } else if inline.code {
                        Tone::Accent
                    } else {
                        Tone::Normal
                    },
                },
            );
        }
        self.end_line();
    }

    fn block(&mut self, block: &Block) {
        match block {
            Block::Paragraph(text) => self.inlines(text, false),
            Block::Heading(text) => self.inlines(text, true),
            Block::Item {
                depth,
                marker,
                text,
            } => {
                let base = self.fonts.px(14).saturating_mul(u32::from(*depth));
                self.x = base;
                let width = self.fonts.width(marker, false);
                self.place(
                    marker,
                    width,
                    Style {
                        tone: Tone::Muted,
                        ..Style::default()
                    },
                );
                self.indent = base.saturating_add(width.max(self.fonts.px(8)) + self.fonts.px(6));
                self.x = self.indent;
                self.inlines(text, false);
                self.indent = 0;
                self.x = 0;
            }
            Block::Code(lines) => {
                let pad = self.fonts.px(8);
                self.fill = Fill::Code;
                self.gap(5);
                (self.indent, self.x) = (pad, pad);
                let full = self.max;
                self.max = full.saturating_sub(pad);
                let style = Style {
                    code: true,
                    ..Style::default()
                };
                for line in lines {
                    if !line.is_empty() {
                        self.long_word(line, style);
                    }
                    self.end_line();
                }
                self.max = full;
                self.gap(5);
                (self.indent, self.x) = (0, 0);
                self.fill = Fill::None;
            }
        }
    }

    fn markdown(&mut self, text: &str) {
        let blocks = parse(text);
        for (i, block) in blocks.iter().enumerate() {
            let tight = matches!(block, Block::Item { .. })
                && i.checked_sub(1)
                    .and_then(|p| blocks.get(p))
                    .is_some_and(|b| matches!(b, Block::Item { .. }));
            if i > 0 {
                self.gap(if tight { 2 } else { 8 });
            }
            self.block(block);
        }
    }

    fn label(&mut self, text: &str, tone: Tone) {
        self.text(
            text,
            Style {
                tone,
                ..Style::default()
            },
        );
        self.end_line();
    }

    fn reply(&mut self, reply: &Reply) {
        let who = reply
            .provider
            .map_or("trellis", trellis_proto::config::AiProvider::as_str);
        self.label(who, Tone::Accent);
        if let Some(header) = self.out.last_mut() {
            header.copy = !reply.text().is_empty();
        }
        for part in &reply.parts {
            self.gap(4);
            match part {
                Part::Text(text) => self.markdown(text),
                Part::Note(note) => self.label(&format!("\u{b7} {note}"), Tone::Muted),
            }
        }
        let pending = reply.pending_text();
        if !pending.trim().is_empty() {
            self.gap(4);
            self.markdown(&pending);
        }
        match &reply.state {
            ReplyState::Done => {}
            ReplyState::Running if !pending.trim().is_empty() => {}
            ReplyState::Running => {
                self.gap(4);
                self.label("Thinking\u{2026}", Tone::Muted);
            }
            ReplyState::Stopped => {
                self.gap(4);
                self.label("Stopped", Tone::Muted);
            }
            ReplyState::Failed(why) => {
                self.gap(4);
                self.label(why, Tone::Urgent);
            }
        }
    }
}

/// The lines of `message` in a column `width` wide, with the space that follows it.
#[must_use]
pub fn message_lines(message: &Message, width: u32, fonts: &Fonts) -> Vec<Line> {
    let mut w = Wrapper::new(fonts, width);
    match &message.body {
        Body::User(text) => {
            let pad = fonts.px(10);
            w.fill = Fill::User;
            w.gap(6);
            (w.indent, w.x) = (pad, pad);
            w.max = width.saturating_sub(pad);
            w.text(text, Style::default());
            w.end_line();
            w.gap(6);
            w.fill = Fill::None;
        }
        Body::Reply(reply) => w.reply(reply),
    }
    w.gap(12);
    w.out
}

/// The message box's text broken into lines, and where the cursor is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputLines {
    /// The lines (without their newlines).
    pub lines: Vec<String>,
    /// The cursor's line.
    pub cursor_line: usize,
    /// The cursor's distance from the left edge.
    pub cursor_x: u32,
}

/// Breaks the message box's `text` to `width`, at spaces where possible.
#[must_use]
pub fn input_lines(text: &str, cursor: usize, width: u32, fonts: &Fonts) -> InputLines {
    let mut out = InputLines {
        lines: Vec::new(),
        cursor_line: 0,
        cursor_x: 0,
    };
    let mut start = 0;
    for logical in text.split('\n') {
        let logical_end = start + logical.len();
        let mut rest = logical;
        loop {
            let mut head = fonts.head(rest, false, width);
            if head.len() < rest.len()
                && let Some(space) = head.rfind(' ')
            {
                head = rest.get(..=space).unwrap_or(head);
            }
            let end = start + head.len();
            // At a wrap the cursor belongs to the start of the next line.
            if cursor >= start && (cursor < end || end == logical_end) && cursor <= end {
                out.cursor_line = out.lines.len();
                let before = text.get(start..cursor).unwrap_or_default();
                out.cursor_x = fonts.body.measure(before, fonts.size_px);
            }
            out.lines.push(head.to_owned());
            rest = rest.get(head.len()..).unwrap_or_default();
            start = end;
            if rest.is_empty() {
                break;
            }
        }
        start = logical_end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{TextError, test_renderer};

    fn fonts() -> Result<Fonts, TextError> {
        let face = Arc::new(test_renderer()?);
        Ok(Fonts::new(Arc::clone(&face), face, 16.0, 1))
    }

    fn reply(parts: Vec<Part>, state: ReplyState) -> Message {
        let mut model = super::super::model::ChatModel::default();
        model.editor.insert("q");
        let _ = model.submit();
        let mut message = model.messages().last().cloned().unwrap_or(Message {
            id: 0,
            revision: 0,
            body: Body::User(String::new()),
        });
        if let Body::Reply(reply) = &mut message.body {
            reply.parts = parts;
            reply.state = state;
        }
        message
    }

    fn words(line: &Line) -> String {
        line.spans
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn shown(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .filter(|l| !l.spans.is_empty())
            .map(words)
            .collect()
    }

    #[test]
    fn no_word_passes_the_edge_and_none_is_lost() -> Result<(), TextError> {
        let fonts = fonts()?;
        let text =
            "the quick brown fox jumps over the lazy dog ".repeat(5) + "x".repeat(200).as_str();
        let message = reply(vec![Part::Text(text.clone())], ReplyState::Done);
        for width in [60, 137, 400] {
            let lines = message_lines(&message, width, &fonts);
            let mut seen = String::new();
            for line in &lines {
                for span in &line.spans {
                    let end = span.x + fonts.width(&span.text, false);
                    assert!(end <= width, "{:?} ends at {end} of {width}", span.text);
                    seen.push_str(&span.text);
                }
            }
            let want = format!("trellis{}", text.replace(' ', ""));
            assert_eq!(seen, want, "width {width}");
        }
        Ok(())
    }

    #[test]
    fn blocks_get_their_look() -> Result<(), TextError> {
        let fonts = fonts()?;
        let message = reply(
            vec![
                Part::Note("looking at the desktop".into()),
                Part::Text(
                    "**Bold** and `code`\n\n- item\n  - deep\n\n```\nx = 1\n\ny\n```".into(),
                ),
            ],
            ReplyState::Done,
        );
        let lines = message_lines(&message, 400, &fonts);
        assert_eq!(
            shown(&lines),
            [
                "trellis",
                "\u{b7} looking at the desktop",
                "Bold and code",
                "\u{2022} item",
                "\u{2022} deep",
                "x = 1",
                "y"
            ]
        );
        assert!(lines.first().is_some_and(|l| l.copy), "the header can copy");
        let span = |text: &str| lines.iter().flat_map(|l| &l.spans).find(|s| s.text == text);
        assert!(span("Bold").is_some_and(|s| s.bold && !s.code));
        assert!(span("code").is_some_and(|s| s.code && !s.bold));
        assert!(span("and").is_some_and(|s| !s.bold && !s.code));
        let x = |text: &str| span(text).map(|s| s.x);
        assert!(x("deep") > x("item"), "nested items are indented");
        let code: Vec<&Line> = lines.iter().filter(|l| l.fill == Fill::Code).collect();
        assert_eq!(code.len(), 5, "padding, three lines (one blank), padding");
        assert!(code.iter().flat_map(|l| &l.spans).all(|s| s.code));
        Ok(())
    }

    #[test]
    fn a_reply_says_how_it_stands() -> Result<(), TextError> {
        let fonts = fonts()?;
        let last = |state| {
            let lines = message_lines(&reply(Vec::new(), state), 400, &fonts);
            assert!(!lines.iter().any(|l| l.copy), "nothing to copy yet");
            shown(&lines).last().cloned().unwrap_or_default()
        };
        assert_eq!(last(ReplyState::Running), "Thinking\u{2026}");
        assert_eq!(last(ReplyState::Stopped), "Stopped");
        assert_eq!(last(ReplyState::Failed("it broke".into())), "it broke");
        Ok(())
    }

    #[test]
    fn the_input_wraps_and_the_cursor_follows() -> Result<(), TextError> {
        let fonts = fonts()?;
        let empty = input_lines("", 0, 200, &fonts);
        assert_eq!(empty.lines, [""]);
        assert_eq!((empty.cursor_line, empty.cursor_x), (0, 0));

        let two = input_lines("ab\ncd", 3, 200, &fonts);
        assert_eq!(two.lines, ["ab", "cd"]);
        assert_eq!((two.cursor_line, two.cursor_x), (1, 0), "after the newline");
        assert_eq!(input_lines("ab\ncd", 2, 200, &fonts).cursor_line, 0);
        let end = input_lines("ab\n", 3, 200, &fonts);
        assert_eq!((end.lines.len(), end.cursor_line), (2, 1));

        let text = "one two three four five six seven";
        let wrapped = input_lines(text, 0, 90, &fonts);
        assert!(wrapped.lines.len() > 2);
        assert_eq!(wrapped.lines.concat(), text, "nothing lost");
        assert!(
            wrapped.lines.iter().rev().skip(1).all(|l| l.ends_with(' ')),
            "broken at spaces: {:?}",
            wrapped.lines
        );
        // Every cursor position is on exactly one line, at a position that only grows there.
        let mut before = (0, 0);
        for cursor in 0..=text.len() {
            let at = input_lines(text, cursor, 90, &fonts);
            let now = (at.cursor_line, at.cursor_x);
            assert!(cursor == 0 || now > before, "{cursor}: {before:?} {now:?}");
            before = now;
        }
        assert_eq!(before.0 + 1, wrapped.lines.len());
        Ok(())
    }

    #[test]
    fn absurd_widths_still_terminate() -> Result<(), TextError> {
        let fonts = fonts()?;
        let message = reply(
            vec![Part::Text("- wide\n\n```\ncode\n```".into())],
            ReplyState::Done,
        );
        for width in [0, 1, 3] {
            assert_ne!(message_lines(&message, width, &fonts).len(), 0);
            assert_eq!(input_lines("wide", 4, width, &fonts).lines.concat(), "wide");
        }
        Ok(())
    }
}
