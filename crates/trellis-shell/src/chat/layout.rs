//! Breaking messages into lines that fit the panel.
//!
//! All lengths are buffer pixels (already multiplied by the output scale). A message becomes
//! sections of [`Line`]s of positioned words; drawing then only walks the lines that are on
//! screen. A reply that is still arriving is laid out again for every frame, so
//! [`MessageLayout`] keeps the sections of everything that is finished, and [`Fonts`] remembers
//! the measurements of the rest.

use std::rc::Rc;

use super::fonts::BreakRule;
pub use super::fonts::Fonts;
use super::markdown::{Block, Inline, parse};
use super::model::{Body, Message, Part, Reply, ReplyState};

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
    /// The spaces before it; they are only room on the screen.
    pub spaces: usize,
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

/// How a line goes on from the one before it when the text is copied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Reads {
    /// It is a line of its own.
    #[default]
    Line,
    /// It is the same line; a space was where it is broken.
    AfterSpace,
    /// It is the same line, broken inside a word.
    InWord,
    /// It is no text but sets apart what is around it.
    Gap,
    /// It is no text.
    Nothing,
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
    /// What it is when the text is copied.
    pub reads: Reads,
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
    /// Spaces since the last word.
    spaces: usize,
    /// How the line being filled goes on from the one before.
    reads: Reads,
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
            spaces: 0,
            reads: Reads::Line,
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
            reads: std::mem::take(&mut self.reads),
        });
        self.x = self.indent;
        self.spaces = 0;
    }

    /// Ends the line only because it is full.
    fn wrap(&mut self, next: Reads) {
        self.end_line();
        self.reads = next;
    }

    fn gap(&mut self, logical: u32) {
        self.out.push(Line {
            height: self.fonts.px(logical),
            fill: self.fill,
            // The items of a list are closer together than that.
            reads: if logical < 4 {
                Reads::Nothing
            } else {
                Reads::Gap
            },
            ..Line::default()
        });
    }

    fn place(&mut self, text: &str, width: u32, style: Style) {
        self.line.push(Span {
            x: self.x,
            spaces: std::mem::take(&mut self.spaces),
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
                        self.spaces = self.spaces.saturating_add(token.len());
                    } else if !self.line.is_empty() {
                        self.wrap(Reads::AfterSpace);
                    }
                } else if self.x.saturating_add(width) <= self.max {
                    self.place(token, width, style);
                } else {
                    if !self.line.is_empty() {
                        let next = if self.spaces > 0 {
                            Reads::AfterSpace
                        } else {
                            Reads::InWord
                        };
                        self.wrap(next);
                    }
                    self.long_word(token, style);
                }
            }
        }
    }

    /// Adds a word on a fresh line, breaking it wherever it has to.
    fn long_word(&mut self, word: &str, style: Style) {
        self.x = self.indent;
        let rule = BreakRule {
            code: style.code,
            at_spaces: false,
            max: self.max.saturating_sub(self.x),
        };
        let mut rest = word;
        loop {
            let mut from = 0;
            for (end, width) in self.fonts.first_lines(rest, rule).iter() {
                if from > 0 {
                    self.wrap(Reads::InWord);
                }
                self.place(rest.get(from..*end).unwrap_or_default(), *width, style);
                from = *end;
            }
            rest = rest.get(from..).unwrap_or_default();
            if rest.is_empty() {
                return;
            }
            self.wrap(Reads::InWord);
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
                self.spaces = 1;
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
}

/// Lines that belong together and do not change once made.
pub type Section = Rc<Vec<Line>>;

/// Lays out one section.
fn section(fonts: &Fonts, width: u32, fill: impl FnOnce(&mut Wrapper<'_>)) -> Section {
    let mut w = Wrapper::new(fonts, width);
    fill(&mut w);
    Rc::new(w.out)
}

/// A laid-out block of Markdown.
#[derive(Debug)]
struct LaidBlock {
    block: Block,
    /// Close to the block before it (items of one list).
    tight: bool,
    section: Section,
}

/// A message's lines, kept so that a change costs only what it changed.
///
/// Made for one width and one [`Fonts`]; start over with a new one if either changes.
#[derive(Debug, Default)]
pub struct MessageLayout {
    /// The finished parts of a reply. Parts are only ever added.
    finished: Vec<Section>,
    /// How many parts those are.
    parts: usize,
    /// The reply's count of changed parts ([`Reply::rewritten`]) those were laid out at.
    rewritten: u64,
    /// The blocks of the text still being written.
    blocks: Vec<LaidBlock>,
    header: Vec<Section>,
    tail: Vec<Section>,
}

/// Shown in place of a reply while a proposal made in it waits for the user.
const HIDDEN_TEXT: &str = "The AI's text is hidden until you decide about its proposal below.";

impl MessageLayout {
    /// The message's sections from top to bottom.
    pub fn sections(&self) -> impl Iterator<Item = &Section> {
        self.header.iter().chain(&self.finished).chain(&self.tail)
    }

    /// Lays out what is new in `message`, which is the same message every time.
    pub fn update(&mut self, message: &Message, width: u32, fonts: &Fonts) {
        self.tail.clear();
        match &message.body {
            Body::User(text) => self.tail.push(section(fonts, width, |w| {
                let pad = fonts.px(10);
                w.fill = Fill::User;
                w.gap(6);
                (w.indent, w.x) = (pad, pad);
                w.max = width.saturating_sub(pad);
                w.text(text, Style::default());
                w.end_line();
                w.gap(6);
                w.fill = Fill::None;
            })),
            Body::Mark(text) => self.tail.push(section(fonts, width, |w| {
                w.label(text, Tone::Muted);
            })),
            Body::Reply(reply) => self.reply(reply, width, fonts),
        }
        self.tail.push(section(fonts, width, |w| w.gap(12)));
    }

    fn reply(&mut self, reply: &Reply, width: u32, fonts: &Fonts) {
        if reply.hidden {
            // Laid out anew when it is shown again.
            self.finished.clear();
            self.blocks.clear();
            self.parts = 0;
            self.header = vec![section(fonts, width, |w| {
                w.label(HIDDEN_TEXT, Tone::Muted);
            })];
            return;
        }
        if self.rewritten != reply.rewritten {
            // A part that was already laid out says something else now: start over.
            self.finished.clear();
            self.blocks.clear();
            (self.parts, self.rewritten) = (0, reply.rewritten);
        }
        let pending = reply.pending_text();
        let writing = !pending.trim().is_empty();
        let who = reply
            .provider
            .map_or("trellis", trellis_proto::config::AiProvider::as_str);
        let has_text = writing || reply.parts.iter().any(|p| matches!(p, Part::Text(_)));
        self.header = vec![section(fonts, width, |w| {
            w.label(who, Tone::Accent);
            if let Some(header) = w.out.last_mut() {
                header.copy = has_text;
                // The AI's name is no part of what it said.
                header.reads = Reads::Gap;
            }
        })];
        let gap = section(fonts, width, |w| w.gap(4));
        for part in reply.parts.iter().skip(self.parts) {
            self.finished.push(Rc::clone(&gap));
            match part {
                Part::Text(text) => {
                    // Usually what was being written until now, so its blocks are known.
                    let sections = self.markdown(text, width, fonts);
                    self.finished.extend(sections);
                    self.blocks.clear();
                }
                Part::Note(note) => self.finished.push(section(fonts, width, |w| {
                    w.label(&format!("\u{b7} {note}"), Tone::Muted);
                })),
            }
        }
        self.parts = reply.parts.len();
        if writing {
            self.tail.push(Rc::clone(&gap));
            let sections = self.markdown(&pending, width, fonts);
            self.tail.extend(sections);
        } else {
            self.blocks.clear();
        }
        let (text, tone) = match &reply.state {
            ReplyState::Done => return,
            ReplyState::Running if writing => return,
            ReplyState::Running => ("Thinking\u{2026}", Tone::Muted),
            ReplyState::Stopped => ("Stopped", Tone::Muted),
            ReplyState::Failed(why) => (why.as_str(), Tone::Urgent),
        };
        self.tail.push(gap);
        self.tail
            .push(section(fonts, width, |w| w.label(text, tone)));
    }

    /// The sections of `text`, one for each block. Blocks that are the same as last time keep
    /// theirs; while text arrives, that is all but the last.
    fn markdown(&mut self, text: &str, width: u32, fonts: &Fonts) -> Vec<Section> {
        let mut known = std::mem::take(&mut self.blocks).into_iter();
        for block in parse(text) {
            let is_item = |b: &Block| matches!(b, Block::Item { .. });
            let before = self.blocks.last();
            let tight = is_item(&block) && before.is_some_and(|b| is_item(&b.block));
            let gap = match (before, tight) {
                (None, _) => None,
                (Some(_), true) => Some(2),
                (Some(_), false) => Some(8),
            };
            let laid = known
                .next()
                .filter(|k| k.tight == tight && k.block == block)
                .unwrap_or_else(|| LaidBlock {
                    section: section(fonts, width, |w| {
                        if let Some(gap) = gap {
                            w.gap(gap);
                        }
                        w.block(&block);
                    }),
                    block,
                    tight,
                });
            self.blocks.push(laid);
        }
        self.blocks.iter().map(|b| Rc::clone(&b.section)).collect()
    }
}

/// `text` in one colour, wrapped to `width`.
#[must_use]
pub fn plain_lines(text: &str, tone: Tone, width: u32, fonts: &Fonts) -> Vec<Line> {
    let mut w = Wrapper::new(fonts, width);
    w.label(text, tone);
    w.out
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

    fn message_lines(message: &Message, width: u32, fonts: &Fonts) -> Vec<Line> {
        let mut layout = MessageLayout::default();
        layout.update(message, width, fonts);
        layout.sections().flat_map(|s| s.iter().cloned()).collect()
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
    fn a_note_that_was_rewritten_is_laid_out_again() -> Result<(), TextError> {
        let fonts = fonts()?;
        let parts = vec![Part::Note("press it".into()), Part::Text("ok".into())];
        let mut message = reply(parts, ReplyState::Done);
        let mut layout = MessageLayout::default();
        layout.update(&message, 400, &fonts);
        if let Body::Reply(reply) = &mut message.body
            && let Some(part) = reply.parts.first_mut()
        {
            *part = Part::Note("it is over".into());
            reply.rewritten += 1;
        }
        layout.update(&message, 400, &fonts);
        let lines: Vec<Line> = layout.sections().flat_map(|s| s.iter().cloned()).collect();
        assert_eq!(shown(&lines), ["trellis", "\u{b7} it is over", "ok"]);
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

    /// Whatever arrives in whatever pieces, the kept sections give the lines a fresh layout
    /// gives, and finished blocks are not made again.
    #[test]
    fn a_growing_reply_is_laid_out_like_a_finished_one() -> Result<(), TextError> {
        use trellis_proto::ai_events::AiEvent;

        let fonts = fonts()?;
        let text = "# Plan\n\nSome **bold words** that wrap around\n- one\n- two\n\n\
                    ```\nlet x = 1;\n\nlet y = 2;\n```\nand `after` it";
        let mut model = super::super::model::ChatModel::default();
        model.editor.insert("q");
        let _ = model.submit();
        let mut kept = MessageLayout::default();
        let check = |kept: &mut MessageLayout, message: Option<&Message>| {
            let Some(message) = message else {
                return;
            };
            kept.update(message, 150, &fonts);
            let lines: Vec<Line> = kept.sections().flat_map(|s| s.iter().cloned()).collect();
            assert_eq!(lines, message_lines(message, 150, &fonts));
        };
        for ch in text.chars() {
            let text = ch.to_string();
            model.apply(AiEvent::Delta { text });
            check(&mut kept, model.messages().last());
        }
        let sections = |kept: &MessageLayout| kept.sections().cloned().collect::<Vec<_>>();
        let before = sections(&kept);
        model.apply(AiEvent::Delta { text: "!".into() });
        check(&mut kept, model.messages().last());
        let same = |now: &[Section]| {
            before
                .iter()
                .zip(now)
                .filter(|(a, b)| Rc::ptr_eq(a, b))
                .count()
        };
        // Heading, paragraph, two items and the code; the last paragraph is new.
        assert_eq!(same(&sections(&kept)), 5);
        let text = format!("{text}!");
        model.apply(AiEvent::Text { text });
        model.apply(AiEvent::Tool {
            name: "x".into(),
            label: "looking".into(),
        });
        check(&mut kept, model.messages().last());
        assert_eq!(same(&sections(&kept)), 5, "becoming final changes nothing");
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
        }
        Ok(())
    }
}
