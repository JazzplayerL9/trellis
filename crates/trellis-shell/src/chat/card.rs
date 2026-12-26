//! Drawing a proposal ([`Card`]) above the message box.
//!
//! It has a frame of its own colour and its own place, outside the conversation, so it cannot
//! be taken for part of a reply, or a reply for it. It names the question it belongs to in the
//! user's own words; the rest is Trellis's text and the exact content
//! ([`trellis_proto::confirm::CardText`]), whatever its kind, and always that Trellis does not
//! judge whether it is safe: no warning is not a good sign. That content is drawn character by
//! character in the code font: no ligature can merge characters, and every character of it is
//! on screen or there is no button to approve it. The same goes for a font that cannot tell all
//! characters apart ([`crate::text::TextRenderer::shows_ascii`]).
//!
//! Lines of a file that would change have a box of their own under a label that says whose text
//! it is. Each starts with its mark, `+` or `-`, in a column nothing else is drawn in, so a line
//! cannot pass for another one or for Trellis's words. They only help to decide: if the card is
//! too high with them, it is shown without them and says so.

use trellis_proto::confirm::ExcerptLine;

use super::confirm::Card;
use super::layout::{Fonts, Line, Tone, plain_lines};
use super::render::{Hit, Painter, code_surface};

/// A card laid out for one frame.
pub(super) struct CardBox {
    id: u64,
    details: Vec<String>,
    title: Vec<Line>,
    question: String,
    facts: Vec<(Vec<Line>, Vec<String>)>,
    /// The label and the rows of the lines that change.
    excerpt: Option<(Vec<Line>, Vec<ExcerptRow>)>,
    remarks: Vec<Line>,
    /// Everything can be read, so it may be approved.
    readable: bool,
    approve: &'static str,
    chat: Option<&'static str>,
    /// How to decide with the keyboard, or that it takes a click.
    hint: String,
    /// Its height, with the space below it.
    pub(super) height: u32,
}

/// The mark a changed line starts with, or `None` where the line before goes on, and the text.
type ExcerptRow = (Option<&'static str>, String);

/// Said about the lines that change.
const EXCERPT: &str = "First changed lines (+ new, - goes away). This is the file's text, not \
Trellis speaking:";

/// Said instead of them if there is no room.
const NO_ROOM: &str = "! There is no room here to show the changed lines.";

/// Cuts `text` into rows of at most `max` pixels between any two characters. A row never ends
/// in a space, where it could not be seen: the space starts the next row.
fn rows(text: &str, max: u32, width: impl Fn(char) -> u32) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0_u32;
    for ch in text.chars() {
        let w = width(ch);
        if !row.is_empty() && used.saturating_add(w) > max {
            let kept = row.trim_end_matches(' ').len();
            // A row of spaces only cannot be avoided; it stays.
            let rest = row.split_off(if kept == 0 { row.len() } else { kept });
            used = rest.chars().map(&width).fold(0, u32::saturating_add);
            rows.push(std::mem::replace(&mut row, rest));
        }
        row.push(ch);
        used = used.saturating_add(w);
    }
    rows.push(row);
    rows
}

fn code_rows(text: &str, max: u32, fonts: &Fonts) -> Vec<String> {
    rows(text, max, |ch| {
        fonts.width(ch.encode_utf8(&mut [0; 4]), true)
    })
}

/// The lines that change, cut into rows at most `max` pixels wide, marks not counted.
fn excerpt_rows(lines: &[ExcerptLine], max: u32, fonts: &Fonts) -> Vec<ExcerptRow> {
    lines
        .iter()
        .flat_map(|line| {
            let mark = if line.added { "+" } else { "-" };
            code_rows(&line.text, max, fonts)
                .into_iter()
                .enumerate()
                .map(move |(at, row)| ((at == 0).then_some(mark), row))
        })
        .collect()
}

/// The width of the column for the marks.
fn mark_width(fonts: &Fonts) -> u32 {
    fonts.width("+", true).saturating_mul(2)
}

fn sum(lines: &[Line]) -> u32 {
    lines
        .iter()
        .fold(0, |sum: u32, line| sum.saturating_add(line.height))
}

/// What is written beside the buttons.
fn hint(card: &Card) -> String {
    let approve = card.text().approve;
    if card.is_click_only() {
        format!("Click {approve} \u{b7} Esc: Cancel")
    } else {
        format!("Ctrl+Enter: {approve} \u{b7} Esc: Cancel")
    }
}

/// Whether buttons with these words fit next to each other into `width`.
fn fit(words: &[&str], width: u32, fonts: &Fonts) -> bool {
    let buttons = words.iter().map(|word| fonts.width(word, false));
    let gaps = u32::try_from(words.len()).unwrap_or(u32::MAX);
    buttons
        .fold(0, u32::saturating_add)
        .saturating_add(fonts.px(8 * 3).saturating_mul(gaps))
        <= width
}

/// Space inside the card's frame.
const PAD: u32 = 10;

impl CardBox {
    /// Lays `card` out in a column `width` wide with `room` to spare above the message box.
    pub(super) fn new(card: &Card, fonts: &Fonts, width: u32, room: u32) -> Self {
        let inner = width.saturating_sub(fonts.px(PAD).saturating_mul(2));
        let code = inner.saturating_sub(fonts.px(PAD).saturating_mul(2));
        let label = |text: &str, tone| plain_lines(text, tone, inner, fonts);
        let text = card.text();
        let asked = format!("You asked: {}", card.question());
        let mut laid = Self {
            id: card.id(),
            details: code_rows(&text.details, code, fonts),
            title: label(
                &format!(
                    "{} The AI proposed it. This box says what it does, not whether it is safe.",
                    text.title
                ),
                Tone::Normal,
            ),
            question: fonts.face(false).ellipsize(&asked, fonts.size_px, inner),
            facts: text
                .facts
                .iter()
                .map(|(what, exact)| {
                    let what = match *what {
                        "" => Vec::new(),
                        what => label(what, Tone::Muted),
                    };
                    (what, code_rows(exact, inner, fonts))
                })
                .collect(),
            excerpt: (!text.excerpt.is_empty()).then(|| {
                let room = code.saturating_sub(mark_width(fonts));
                let rows = excerpt_rows(&text.excerpt, room, fonts);
                (label(EXCERPT, Tone::Muted), rows)
            }),
            remarks: text
                .warnings
                .iter()
                .flat_map(|warning| label(&format!("! {warning}"), Tone::Urgent))
                .collect(),
            approve: text.approve,
            chat: text
                .chat
                .filter(|chat| fit(&[chat, text.approve, "Cancel"], inner, fonts)),
            hint: hint(card),
            readable: fonts.face(true).shows_ascii(),
            height: 0,
        };
        laid.height = laid.full_height(fonts);
        if laid.height > room && laid.excerpt.take().is_some() {
            laid.remarks.extend(label(NO_ROOM, Tone::Urgent));
            laid.height = laid.full_height(fonts);
        }
        if laid.height > room || !laid.readable {
            let why = if laid.readable {
                "The AI proposed something, but it cannot be shown in full here."
            } else {
                "The AI proposed something, but no font is there to show it exactly."
            };
            laid.readable = false;
            laid.title = label(why, Tone::Normal);
            laid.details = Vec::new();
            laid.excerpt = None;
            (laid.facts, laid.remarks) = (Vec::new(), Vec::new());
            laid.height = laid.full_height(fonts);
        }
        laid
    }

    fn full_height(&self, fonts: &Fonts) -> u32 {
        let count = |rows: &[String]| u32::try_from(rows.len()).unwrap_or(u32::MAX);
        let (mut rows, mut labels) = (count(&self.details).saturating_add(2), 0_u32);
        for (label, exact) in &self.facts {
            rows = rows.saturating_add(count(exact));
            labels = labels.saturating_add(sum(label));
        }
        let mut gaps = PAD * 2 + 6 + 12 + 6 + 4 + 8;
        if let Some((label, lines)) = &self.excerpt {
            rows = rows.saturating_add(u32::try_from(lines.len()).unwrap_or(u32::MAX));
            labels = labels.saturating_add(sum(label));
            gaps = gaps.saturating_add(4 + 12 + 6);
        }
        fonts
            .line_height()
            .saturating_mul(rows)
            .saturating_add(sum(&self.title))
            .saturating_add(labels)
            .saturating_add(sum(&self.remarks))
            .saturating_add(fonts.px(gaps))
    }

    /// Draws it with its top left corner at `(left, top)`.
    pub(super) fn paint(&self, p: &mut Painter<'_, '_>, (left, top, width): (u32, u32, u32)) {
        let (theme, fonts) = (p.theme, p.fonts);
        let (pad, row) = (fonts.px(PAD), fonts.line_height());
        let height = self.height.saturating_sub(fonts.px(8));
        let edge = fonts.px(2);
        p.rounded((left, top, width, height), 8, theme.accent);
        p.rounded(
            (
                left.saturating_add(edge),
                top.saturating_add(edge),
                width.saturating_sub(edge.saturating_mul(2)),
                height.saturating_sub(edge.saturating_mul(2)),
            ),
            7,
            theme.background,
        );
        let x = left.saturating_add(pad);
        let first = top.saturating_add(pad);
        p.text(x, first, &self.question, false, theme.muted);
        let mut y = p.lines(x, first.saturating_add(row), &self.title);
        if !self.details.is_empty() {
            y = y.saturating_add(fonts.px(6));
            let count = u32::try_from(self.details.len()).unwrap_or(0);
            let box_h = row.saturating_mul(count).saturating_add(fonts.px(12));
            let box_w = width.saturating_sub(pad.saturating_mul(2));
            p.rounded((x, y, box_w, box_h), 6, code_surface(theme));
            let inside = (x.saturating_add(pad), y.saturating_add(fonts.px(6)));
            p.exact(inside, &self.details, theme.foreground);
            y = y.saturating_add(box_h).saturating_add(fonts.px(6));
        }
        for (label, exact) in &self.facts {
            y = p.lines(x, y, label);
            y = p.exact((x, y), exact, theme.foreground);
        }
        if let Some((label, lines)) = &self.excerpt {
            y = p.lines(x, y, label).saturating_add(fonts.px(4));
            y = paint_excerpt(
                p,
                (x, y, width.saturating_sub(pad.saturating_mul(2))),
                lines,
            );
        }
        y = p.lines(x, y, &self.remarks).saturating_add(fonts.px(4));
        let right = left.saturating_add(width).saturating_sub(pad);
        let gap = fonts.px(8);
        let cancel = p.button(right, y, "Cancel", theme.foreground, Hit::Cancel(self.id));
        if self.readable {
            let run = cancel.saturating_sub(gap);
            let mut run = p.button(run, y, self.approve, theme.accent, Hit::Run(self.id));
            if let Some(chat) = self.chat {
                let left = run.saturating_sub(gap);
                run = p.button(left, y, chat, theme.accent, Hit::ForChat(self.id));
            }
            let room = run.saturating_sub(gap).saturating_sub(x);
            let hint = fonts.face(false).ellipsize(&self.hint, fonts.size_px, room);
            p.text(x, y.saturating_add(fonts.px(3)), &hint, false, theme.muted);
        }
    }
}

/// Draws the lines that change in a box at `(x, y)` that is `width` wide, and returns where the
/// next thing goes.
fn paint_excerpt(
    p: &mut Painter<'_, '_>,
    (x, y, width): (u32, u32, u32),
    lines: &[ExcerptRow],
) -> u32 {
    let (theme, fonts) = (p.theme, p.fonts);
    let row = fonts.line_height();
    let count = u32::try_from(lines.len()).unwrap_or(0);
    let height = row.saturating_mul(count).saturating_add(fonts.px(12));
    p.rounded((x, y, width, height), 6, code_surface(theme));
    let left = x.saturating_add(fonts.px(PAD));
    let text = left.saturating_add(mark_width(fonts));
    let mut at = y.saturating_add(fonts.px(6));
    for (mark, line) in lines {
        if let Some(mark) = mark {
            p.text(left, at, mark, true, theme.accent);
        }
        at = p.exact((text, at), std::slice::from_ref(line), theme.foreground);
    }
    y.saturating_add(height).saturating_add(fonts.px(6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::test_renderer;

    #[test]
    fn only_the_start_of_a_changed_line_has_a_mark() -> Result<(), crate::text::TextError> {
        let face = std::sync::Arc::new(test_renderer()?);
        let fonts = Fonts::new(std::sync::Arc::clone(&face), face, 16.0, 1);
        let line = |added, text: &str| ExcerptLine {
            added,
            text: text.to_owned(),
        };
        let lines = [line(false, ""), line(true, "- not removed")];
        let rows = excerpt_rows(&lines, 10_000, &fonts);
        assert_eq!(
            rows,
            [
                (Some("-"), String::new()),
                (Some("+"), "- not removed".to_owned())
            ]
        );
        let narrow = excerpt_rows(&lines, fonts.width("aaaa", true), &fonts);
        assert!(narrow.len() > 3);
        assert_eq!(narrow.iter().filter(|(mark, _)| mark.is_some()).count(), 2);
        let text: String = narrow.iter().map(|(_, row)| row.as_str()).collect();
        assert_eq!(text, "- not removed");
        Ok(())
    }

    #[test]
    fn the_hint_names_only_what_approves() {
        use trellis_proto::confirm::{Offer, Origin, Proposal};
        let offer = Offer {
            id: 5,
            what: Proposal::TerminalCommand(trellis_proto::terminal_command::TerminalCommand {
                command: "ls".to_owned(),
                dir: "/home/me".to_owned(),
            }),
            origin: Origin::Question("t".to_owned()),
            expires_in_ms: 60_000,
        };
        let card = Card::new(offer, ("t", "q"), trellis_proto::clock::Clock::now());
        let hint_of = |click| card.clone().map(|c| hint(&c.with_click_only(click)));
        assert_eq!(
            hint_of(false).as_deref(),
            Some("Ctrl+Enter: Run \u{b7} Esc: Cancel")
        );
        assert_eq!(
            hint_of(true).as_deref(),
            Some("Click Run \u{b7} Esc: Cancel")
        );
    }

    #[test]
    fn rows_keep_every_character_and_show_every_space() {
        let cut = |text: &str, max| rows(text, max, |_| 1);
        assert_eq!(cut("abcdefg", 3), ["abc", "def", "g"]);
        assert_eq!(cut("rm -rf / home", 8), ["rm -rf /", " home"]);
        assert_eq!(cut("rm -rf / home", 9), ["rm -rf /", " home"]);
        assert_eq!(cut("ab    cd", 4), ["ab", "    ", "cd"]);
        assert_eq!(cut("abc", 0), ["a", "b", "c"], "always goes on");
        let odd = "a  b   c    d e f    g -- 'x  y'";
        for max in 1..20 {
            let rows = cut(odd, max);
            assert_eq!(rows.concat(), odd);
            assert!(
                rows.iter()
                    .all(|r| r.trim_end_matches(' ').is_empty() || !r.ends_with(' ')),
                "{rows:?}"
            );
        }
    }
}
