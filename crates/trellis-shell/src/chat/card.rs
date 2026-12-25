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
                .map(|(what, exact)| (label(what, Tone::Muted), code_rows(exact, inner, fonts)))
                .collect(),
            remarks: text
                .warnings
                .iter()
                .flat_map(|warning| label(&format!("! {warning}"), Tone::Urgent))
                .collect(),
            approve: text.approve,
            chat: text.chat,
            hint: hint(card),
            readable: fonts.face(true).shows_ascii(),
            height: 0,
        };
        laid.height = laid.full_height(fonts);
        if laid.height > room || !laid.readable {
            let why = if laid.readable {
                "The AI proposed something, but it cannot be shown in full here."
            } else {
                "The AI proposed something, but no font is there to show it exactly."
            };
            laid.readable = false;
            laid.title = label(why, Tone::Normal);
            laid.details = Vec::new();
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
        let gaps = PAD * 2 + 6 + 12 + 6 + 4 + 8;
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

#[cfg(test)]
mod tests {
    use super::*;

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
