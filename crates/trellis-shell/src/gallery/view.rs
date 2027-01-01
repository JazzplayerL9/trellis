//! Drawing the drawer and finding what a click is on.
//!
//! The head (the box for a new wish) and the foot (what happened last, and Undo) stay; the
//! lists between them scroll. The lists are laid out as blocks in a column of their own and
//! painted into a buffer taller than their part of the drawer, so what is half scrolled out is
//! simply not copied.
//!
//! # A widget's picture is only a picture
//! It is drawn smaller and paler, inside a sunken frame no control ever overlaps, and has no
//! [`Target`]: a click on it does nothing, and a button painted by a script never looks like one
//! of the drawer's, which are all outside the frame.

use egui::Color32;

use super::model::{
    Asking, Button, CLOSED_BUTTONS, Gate, Model, Silence, Target, open_buttons, tool_buttons,
};
use super::wire::{Closed, LARGE, PREVIEW, Picture, Ready, State, Tool};
use crate::canvas::Canvas;
use crate::chat::fonts::Fonts;
use crate::chat::input_layout::InputLayout;
use crate::theme::ResolvedTheme;
use crate::widgets::scene::{Area, Look, Mark, Scene, mix};

/// Space at the edges, in logical pixels.
/// Above a widget that is open to be used.
const OPEN: &str = "In the frame is the widget itself, to use.";

/// The same once its script is another one.
const OPEN_CHANGED: &str = "Changed since you opened it. Look before you click.";

const PAD: u32 = 14;
/// Space inside a card.
const INNER: u32 = 10;
/// Space between buttons and between cards.
const GAP: u32 = 8;
const BUTTON_HEIGHT: u32 = 28;
const RADIUS: u32 = 8;

/// Most lines the box for a wish grows to.
const MAX_INPUT_LINES: usize = 5;
/// Most lines of the AI's answer shown.
const MAX_ANSWER_LINES: usize = 4;

/// How much of a preview's own colours shows, of 255.
const PREVIEW_STRENGTH: u16 = 205;

/// Where a control is.
type Hit = (Area, Target);

/// Something to draw, from its own top-left corner.
#[derive(Default)]
struct Block {
    height: u32,
    marks: Vec<Mark>,
    hits: Vec<(Area, Target)>,
    /// Where a widget's picture goes.
    well: Option<(Area, i64)>,
}

/// The open widget's picture as it is on view.
struct Shown {
    /// The part that shows.
    area: Area,
    /// Its top-left corner, which may be scrolled away.
    corner: (i64, i64),
}

/// What has to be remembered between frames.
#[derive(Default)]
pub struct View {
    /// Whether the keyboard is the drawer's.
    pub focused: bool,
    /// Buffer pixels scrolled off the top of the lists.
    scroll: u32,
    total: u32,
    page: u32,
    input: InputLayout,
    fonts: Option<Fonts>,
    hits: Vec<(Area, Target)>,
    wells: Vec<(Area, i64)>,
    /// Where the open widget's picture is.
    open: Option<Shown>,
    /// Which widget was open in the last frame.
    was_open: Option<i64>,
    /// Where the lists' controls are, had they not been scrolled, and whose places are open.
    laid: Vec<(u32, u32, Target)>,
    placing: Option<i64>,
    moved: bool,
}

impl View {
    /// A view that has the keyboard, at the top of the lists.
    #[must_use]
    pub fn with_keyboard() -> Self {
        Self {
            focused: true,
            ..Self::default()
        }
    }

    /// The control at the buffer position `at`.
    #[must_use]
    pub fn target_at(&self, at: (f64, f64)) -> Option<Target> {
        let hit = self.hits.iter().find(|(area, _)| area.contains(at));
        hit.map(|(_, target)| *target)
    }

    /// The pixel of the open widget's picture at the buffer position `at`. The drawer's own
    /// controls come first; they are never on it.
    #[must_use]
    pub fn picture_at(&self, at: (f64, f64)) -> Option<(u32, u32)> {
        let shown = self.open.as_ref()?;
        if !shown.area.contains(at) || self.target_at(at).is_some() {
            return None;
        }
        // On the surface, so in range.
        #[allow(clippy::cast_possible_truncation)]
        let pixel = |v: f64, from: i64| u32::try_from(v.floor() as i64 - from).ok();
        Some((pixel(at.0, shown.corner.0)?, pixel(at.1, shown.corner.1)?))
    }

    /// Where every control is, in buffer pixels.
    #[must_use]
    pub fn hits(&self) -> &[(Area, Target)] {
        &self.hits
    }

    /// The widgets whose picture is at least partly on view, and where.
    #[must_use]
    pub fn wells(&self) -> &[(Area, i64)] {
        &self.wells
    }

    /// Whether the last frame moved controls that were on view, other than because the user
    /// scrolled or opened a choice of places.
    #[must_use]
    pub const fn has_moved(&self) -> bool {
        self.moved
    }

    /// Notes where the lists' controls are, `top` pixels down and further.
    fn note_layout(&mut self, blocks: &[(u32, Block)], top: u32, placing: Option<i64>) {
        let laid = blocks.iter().flat_map(|(at, block)| {
            let hits = block.hits.iter();
            hits.map(move |(area, target)| (area.x, top + at + area.y, *target))
        });
        let laid: Vec<_> = laid.collect();
        let was_seen = |target| self.hits.iter().any(|(_, seen)| *seen == target);
        let same_places = placing == self.placing;
        self.moved = same_places
            && self
                .laid
                .iter()
                .any(|was| was_seen(was.2) && !laid.contains(was));
        (self.laid, self.placing) = (laid, placing);
    }

    /// Scrolls the lists down by `pixels` buffer pixels, or up.
    pub fn scroll_by(&mut self, pixels: f64) {
        let most = self.total.saturating_sub(self.page);
        let to = (f64::from(self.scroll) + pixels).clamp(0.0, f64::from(most));
        // In range by the clamp.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let to = to.round() as u32;
        self.scroll = to;
    }

    /// Scrolls by most of a page.
    pub fn scroll_page(&mut self, up: bool) {
        let page = f64::from(self.page) * 0.85;
        self.scroll_by(if up { -page } else { page });
    }

    /// Scrolls as little as needed to show `top..bottom` of the lists.
    fn show(&mut self, top: u32, bottom: u32) {
        if bottom > self.scroll.saturating_add(self.page) {
            self.scroll = bottom.saturating_sub(self.page);
        }
        self.scroll = self.scroll.min(top);
    }
}

/// `text` in at most `most` lines of `width`, the last one shortened if there is more.
fn wrapped(look: &Look, text: &str, size: f32, width: u32, most: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut words = text.split_whitespace().peekable();
    while words.peek().is_some() {
        if lines.len() + 1 >= most {
            let rest: Vec<&str> = words.collect();
            lines.push(look.text.ellipsize(&rest.join(" "), size, width));
            break;
        }
        let mut line = String::new();
        while let Some(word) = words.peek() {
            let longer = if line.is_empty() {
                (*word).to_owned()
            } else {
                format!("{line} {word}")
            };
            if !line.is_empty() && look.text.measure(&longer, size) > width {
                break;
            }
            line = longer;
            words.next();
        }
        lines.push(look.text.ellipsize(&line, size, width));
    }
    lines
}

/// Lays blocks out for one frame.
struct Draw<'d> {
    look: &'d Look,
    model: &'d Model,
    focused: bool,
}

impl Draw<'_> {
    fn small(&self) -> f32 {
        self.look.size(0.85)
    }

    fn line_height(&self, size: f32) -> u32 {
        self.look.text.metrics(size).height() + self.look.px(3)
    }

    /// One line of text with its top at `y`.
    fn text(&self, block: &mut Block, (x, y): (u32, u32), text: &str, size: f32, color: Color32) {
        let baseline = self
            .look
            .text
            .metrics(size)
            .centered_baseline(y, self.line_height(size));
        block.marks.push(Mark::Text {
            x,
            baseline,
            width: u32::MAX,
            text: text.to_owned(),
            size,
            color,
        });
    }

    fn button_width(&self, label: &str) -> u32 {
        self.look.text.measure(label, self.small()) + self.look.px(20)
    }

    fn button(&self, block: &mut Block, area: Area, label: &str, target: Target) {
        let look = self.look;
        let theme = &look.theme;
        let on = matches!(target, Target::Widget(_, Button::Keep | Button::KeepChange));
        let color = match target {
            Target::Widget(_, Button::Delete) => theme.privacy_indicator,
            Target::Stop => theme.urgent,
            _ if on => theme.accent,
            _ => theme.foreground,
        };
        let line = look.px(2);
        if self.focused && self.model.focus() == target {
            block.marks.push(Mark::Rounded {
                area: Area {
                    x: area.x.saturating_sub(line),
                    y: area.y.saturating_sub(line),
                    w: area.w + line * 2,
                    h: area.h + line * 2,
                },
                radius: look.px(RADIUS),
                color: theme.accent,
            });
        }
        let share = if self.model.hover == Some(target) {
            70
        } else {
            38
        };
        block.marks.push(Mark::Rounded {
            area,
            radius: look.px(6),
            color: mix(theme.background, theme.foreground, share),
        });
        let size = self.small();
        let label = look
            .text
            .ellipsize(label, size, area.w.saturating_sub(look.px(8)));
        let left = area.w.saturating_sub(look.text.measure(&label, size)) / 2;
        let baseline = look.text.metrics(size).centered_baseline(area.y, area.h);
        block.marks.push(Mark::Text {
            x: area.x + left,
            baseline,
            width: area.w,
            text: label,
            size,
            color,
        });
        block.hits.push((area, target));
    }

    /// Buttons side by side from `(x, y)`, wrapping at `right`; returns where they end.
    fn buttons(
        &self,
        block: &mut Block,
        (x, y, right): (u32, u32, u32),
        buttons: &[(&str, Target)],
    ) -> u32 {
        let (h, gap) = (self.look.px(BUTTON_HEIGHT), self.look.px(GAP));
        let (mut left, mut top) = (x, y);
        for (label, target) in buttons {
            let w = self.button_width(label).min(right.saturating_sub(x));
            if left > x && left + w > right {
                left = x;
                top += h + gap;
            }
            let area = Area {
                x: left,
                y: top,
                w,
                h,
            };
            self.button(block, area, label, *target);
            left += w + gap;
        }
        top + h
    }

    /// A card's background, under everything else in `block`.
    fn card(&self, block: &mut Block, width: u32) {
        let look = self.look;
        let area = Area {
            w: width,
            h: block.height,
            ..Area::default()
        };
        let color = mix(look.theme.background, look.theme.foreground, 14);
        let radius = look.px(RADIUS);
        block.marks.insert(
            0,
            Mark::Rounded {
                area,
                radius,
                color,
            },
        );
    }

    fn heading(&self, text: &str) -> Block {
        let mut block = Block::default();
        let size = self.small();
        let top = self.look.px(8);
        self.text(&mut block, (0, top), text, size, self.look.theme.muted);
        block.height = top + self.line_height(size);
        block
    }

    fn note(&self, text: &str, width: u32) -> Block {
        let mut block = Block::default();
        let size = self.look.size(1.0);
        for line in wrapped(self.look, text, size, width, 8) {
            let at = (0, block.height);
            self.text(&mut block, at, &line, size, self.look.theme.muted);
            block.height += self.line_height(size);
        }
        block
    }

    fn tool(&self, tool: &Tool, width: u32) -> Block {
        let look = self.look;
        let theme = &look.theme;
        let mut block = Block::default();
        let inner = look.px(INNER);
        let well = Area {
            x: inner,
            y: inner,
            w: look.px(PREVIEW.0 + 8),
            h: look.px(PREVIEW.1 + 8),
        };
        self.well(&mut block, well, tool.id);
        let x = well.x + well.w + look.px(12);
        let room = width.saturating_sub(x + inner);
        let (body, small) = (look.size(1.05), self.small());
        let mut y = inner;
        for line in wrapped(look, &tool.title, body, room, 2) {
            self.text(&mut block, (x, y), &line, body, theme.foreground);
            y += self.line_height(body);
        }
        let (mark, color) = on_screen_mark(tool, theme);
        self.text(&mut block, (x, y), mark, small, color);
        y += self.line_height(small);
        let mut facts = vec![(standing(tool), theme.muted)];
        if tool.changed_by_ai {
            facts.push(("The AI changed it".to_owned(), theme.urgent));
        } else if tool.trouble {
            facts.push(("It has a problem".to_owned(), theme.urgent));
        }
        for (text, color) in facts {
            let text = look.text.ellipsize(&text, small, room);
            self.text(&mut block, (x, y), &text, small, color);
            y += self.line_height(small);
        }
        y = self.missed(&mut block, tool, (x, y, room));
        let left = (well.y + well.h).saturating_sub(y) / self.line_height(small).max(1);
        let lines = usize::try_from(left).unwrap_or(0).min(3);
        if lines > 0 {
            for line in wrapped(look, &tool.about, small, room, lines) {
                self.text(&mut block, (x, y), &line, small, theme.muted);
                y += self.line_height(small);
            }
        }
        let y = (well.y + well.h).max(y) + look.px(GAP);
        let placing = self.model.placing == Some(tool.id);
        let lines = tool_buttons(tool, placing);
        block.height = self.rows(&mut block, tool, lines, (y, inner, width)) + inner;
        self.card(&mut block, width);
        block
    }

    /// The buttons `lines` of `tool` from `y` down, `inner` from both sides; returns where they
    /// end.
    fn rows(
        &self,
        block: &mut Block,
        tool: &Tool,
        lines: Vec<Vec<Button>>,
        (mut y, inner, width): (u32, u32, u32),
    ) -> u32 {
        let gap = self.look.px(GAP);
        for line in lines {
            let labelled: Vec<(&str, Target)> = line
                .iter()
                .map(|b| (label(*b, tool), Target::Widget(tool.id, *b)))
                .collect();
            let right = width.saturating_sub(inner);
            y = if matches!(line.first(), Some(Button::Spot(_))) {
                self.spots(block, (inner, y, right), &labelled)
            } else {
                self.buttons(block, (inner, y, right), &labelled)
            } + gap;
        }
        y.saturating_sub(gap)
    }

    /// Says that the widgets are hidden, with the way back.
    fn hidden(&self, width: u32) -> Block {
        let button = ("Bring them back", Target::BringBack);
        let how = "Super+Shift+W hides them and brings them back";
        self.put_away("Your widgets are hidden", how, &[button], width)
    }

    /// The widget that is used inside the drawer: a frame of the drawer's with its picture, and
    /// below it what can be done with it.
    fn open(&self, tool: &Tool, width: u32) -> Block {
        let look = self.look;
        let theme = &look.theme;
        let mut block = Block::default();
        let small = self.small();
        // Both take the same room, so that a change does not move the widget under the pointer.
        let usual = wrapped(look, OPEN, small, width, 2);
        let changed = wrapped(look, OPEN_CHANGED, small, width, 2);
        let lines = u32::try_from(usual.len().max(changed.len())).unwrap_or(2);
        let (said, color) = if self.model.changed_since {
            (changed, theme.urgent)
        } else {
            (usual, theme.muted)
        };
        let mut y = 0;
        for line in said {
            self.text(&mut block, (0, y), &line, small, color);
            y += self.line_height(small);
        }
        y = self.line_height(small) * lines + look.px(4);
        let line = look.px(2);
        let most = (look.px(LARGE.0), look.px(LARGE.1));
        let size = self.model.large.as_ref().map(|p| p.size);
        let tall = size.map_or_else(|| look.px(PREVIEW.1), |(_, h)| h.min(most.1));
        let frame = Area {
            x: 0,
            y,
            w: width,
            h: tall + (line + look.px(4)) * 2,
        };
        let inside = Area {
            x: line,
            y: y + line,
            w: width.saturating_sub(line * 2),
            h: frame.h - line * 2,
        };
        let radius = look.px(RADIUS);
        for (area, color) in [(frame, theme.accent), (inside, self.well_color())] {
            block.marks.push(Mark::Rounded {
                area,
                radius,
                color,
            });
        }
        block.well = Some((inside, tool.id));
        y += frame.h + look.px(GAP);
        let (mark, color) = on_screen_mark(tool, theme);
        let standing = format!("{mark} \u{b7} {}", standing(tool));
        let standing = look.text.ellipsize(&standing, small, width);
        self.text(&mut block, (0, y), &standing, small, color);
        y += self.line_height(small);
        y = self.missed(&mut block, tool, (0, y, width)) + look.px(6);
        let placing = self.model.placing == Some(tool.id);
        let lines = open_buttons(tool, placing);
        block.height = self.rows(&mut block, tool, lines, (y, 0, width)) + look.px(4);
        block
    }

    /// Says at `(x, y)` that the timer of `tool` ended, if no notification did; returns where
    /// that ends. The widget's own words are in quotation marks.
    fn missed(&self, block: &mut Block, tool: &Tool, (x, mut y, room): (u32, u32, u32)) -> u32 {
        let Some(missed) = &tool.missed else {
            return y;
        };
        let small = self.small();
        let text = format!(
            "Its timer ended at {}: \u{201c}{}\u{201d}",
            missed.when, missed.text
        );
        for line in wrapped(self.look, &text, small, room, 6) {
            self.text(block, (x, y), &line, small, self.look.theme.urgent);
            y += self.line_height(small);
        }
        y
    }

    /// Three places side by side, laid out like the screen they stand for.
    fn spots(
        &self,
        block: &mut Block,
        (x, y, right): (u32, u32, u32),
        spots: &[(&str, Target)],
    ) -> u32 {
        let (h, gap) = (self.look.px(BUTTON_HEIGHT), self.look.px(GAP));
        let w = right.saturating_sub(x + gap * 2) / 3;
        let mut left = x;
        for (label, target) in spots {
            let area = Area { x: left, y, w, h };
            self.button(block, area, label, *target);
            left += w + gap;
        }
        y + h
    }

    /// The sunken frame a widget's picture goes into.
    fn well(&self, block: &mut Block, area: Area, id: i64) {
        let look = self.look;
        let theme = &look.theme;
        let line = look.px(1);
        let edge = mix(theme.background, theme.muted, 90);
        for (inset, color) in [(0, edge), (line, self.well_color())] {
            block.marks.push(Mark::Rounded {
                area: Area {
                    x: area.x + inset,
                    y: area.y + inset,
                    w: area.w.saturating_sub(inset * 2),
                    h: area.h.saturating_sub(inset * 2),
                },
                radius: look.px(6),
                color,
            });
        }
        block.well = Some((area, id));
    }

    fn well_color(&self) -> Color32 {
        mix(
            self.look.theme.background,
            Color32::from_rgb(110, 110, 110),
            45,
        )
    }

    fn closed(&self, closed: &Closed, width: u32) -> Block {
        let when = if closed.was_kept {
            format!("was in your tools, closed {}", closed.when)
        } else {
            format!("closed {}", closed.when)
        };
        let labels = ["Bring back", "Keep in my tools", "Delete"];
        let buttons: Vec<(&str, Target)> = labels
            .into_iter()
            .zip(CLOSED_BUTTONS.map(|b| Target::Widget(closed.id, b)))
            .collect();
        self.put_away(&closed.title, &when, &buttons, width)
    }

    fn deleted(&self, deleted: &Closed, width: u32) -> Block {
        let until = format!("Deleted, can be brought back until {}", deleted.when);
        let button = ("Bring back", Target::Widget(deleted.id, Button::Restore));
        self.put_away(&deleted.title, &until, &[button], width)
    }

    /// A widget without a picture: its name, what became of it and its buttons.
    fn put_away(&self, title: &str, when: &str, buttons: &[(&str, Target)], width: u32) -> Block {
        let look = self.look;
        let mut block = Block::default();
        let inner = look.px(INNER);
        let (body, small) = (look.size(1.0), self.small());
        let room = width.saturating_sub(inner * 2);
        let title = look.text.ellipsize(title, body, room);
        self.text(
            &mut block,
            (inner, inner),
            &title,
            body,
            look.theme.foreground,
        );
        let y = inner + self.line_height(body);
        let when = look.text.ellipsize(when, small, room);
        self.text(&mut block, (inner, y), &when, small, look.theme.muted);
        let y = y + self.line_height(small) + look.px(6);
        let right = width.saturating_sub(inner);
        block.height = self.buttons(&mut block, (inner, y, right), buttons) + inner;
        self.card(&mut block, width);
        block
    }

    fn ready(&self, ready: &Ready, width: u32) -> Block {
        let buttons = [
            ("On screen", Target::Add(ready.id, true)),
            ("Tools only", Target::Add(ready.id, false)),
        ];
        self.put_away(&ready.title, &ready.about, &buttons, width)
    }

    /// The lists, or why there are none, with the space above each block.
    fn body(&self, width: u32) -> Vec<(u32, Block)> {
        let gap = self.look.px(GAP);
        let Some(lists) = self.model.lists() else {
            let off = self
                .model
                .reply
                .as_ref()
                .is_some_and(|r| r.state == State::Off);
            let why = match self.model.gate {
                Gate::Blackout => {
                    "Privacy Blackout is on, so your widgets are hidden and the AI \
                                   is paused. Super+Shift+P turns it off."
                }
                Gate::Locked => "The screen is locked, so your widgets are hidden.",
                Gate::Alone => {
                    "Waiting for trellis-supervisor. Until it is back, your widgets \
                                stay hidden."
                }
                Gate::Open if off => {
                    "Widgets are turned off. Set enabled = true under [conjure] \
                                      in trellis.toml to show them."
                }
                Gate::Open if self.model.missing == Some(Silence::NotRunning) => {
                    "The widget process is not running. trellis-reload starts it."
                }
                Gate::Open if self.model.missing.is_some() => {
                    "The widgets are slow to answer. Still asking\u{2026}"
                }
                // The answer is under way.
                Gate::Waiting | Gate::Open => return Vec::new(),
            };
            return vec![(gap, self.note(why, width))];
        };
        if let Some(tool) = self.model.opened() {
            return vec![(gap, self.open(tool, width))];
        }
        let mut out = Vec::new();
        if lists.hidden {
            out.push((gap, self.hidden(width)));
        }
        out.push((0, self.heading("Your widgets")));
        if lists.tools.is_empty() {
            let hint = "None yet. Ask for one above, or add one of the ready-made ones below.";
            out.push((gap, self.note(hint, width)));
        }
        out.extend(lists.tools.iter().map(|t| (gap, self.tool(t, width))));
        if !lists.closed.is_empty() {
            out.push((gap, self.heading("Recently closed")));
            out.extend(lists.closed.iter().map(|c| (gap, self.closed(c, width))));
        }
        if !lists.deleted.is_empty() {
            out.push((gap, self.heading("Deleted")));
            out.extend(lists.deleted.iter().map(|d| (gap, self.deleted(d, width))));
        }
        if !lists.ready.is_empty() {
            out.push((gap, self.heading("Ready-made")));
            out.extend(lists.ready.iter().map(|r| (gap, self.ready(r, width))));
        }
        out
    }

    /// The title, the box and what became of the last wish.
    fn head(&self, view: &mut View, fonts: &Fonts, width: u32) -> Block {
        let look = self.look;
        let theme = &look.theme;
        let mut block = Block::default();
        let pad = look.px(PAD);
        let w = self.button_width("Close");
        let close = Area {
            x: width.saturating_sub(pad + w),
            y: look.px(8),
            w,
            h: look.px(BUTTON_HEIGHT),
        };
        self.button(&mut block, close, "Close", Target::Close);
        let mut left = pad;
        let mut name = "Conjure".to_owned();
        let size = look.size(1.0);
        if let Some(tool) = self.model.opened() {
            let back = Area {
                x: pad,
                w: self.button_width("Back"),
                ..close
            };
            self.button(&mut block, back, "Back", Target::Back);
            left = back.x + back.w + look.px(12);
            let room = close.x.saturating_sub(left + look.px(12));
            name = look.text.ellipsize(&tool.title, size, room);
        }
        let at = (left, look.px(11));
        self.text(&mut block, at, &name, size, theme.foreground);
        let mut y = close.y + close.h + look.px(GAP);
        if self.model.takes_text() {
            y = self.ask_box(&mut block, view, fonts, (y, width));
            y = self.asking(&mut block, (y, width));
        }
        block.marks.push(Mark::Rounded {
            area: Area {
                y,
                w: width,
                h: look.px(1),
                ..Area::default()
            },
            radius: 0,
            color: look.raised(),
        });
        block.height = y + look.px(1);
        block
    }

    fn ask_box(
        &self,
        block: &mut Block,
        view: &mut View,
        fonts: &Fonts,
        (y, width): (u32, u32),
    ) -> u32 {
        let look = self.look;
        let theme = &look.theme;
        let (pad, inner) = (look.px(PAD), look.px(9));
        let row = fonts.line_height();
        let send = self.button_width("Ask");
        let room = width.saturating_sub(pad * 2 + inner * 2 + send + look.px(GAP));
        let editor = &self.model.editor;
        let typing = self.focused && self.model.focus() == Target::Ask;
        let rows = view
            .input
            .update(editor.text(), editor.cursor(), room, fonts, MAX_INPUT_LINES);
        let count = u32::try_from(rows.rows.len()).unwrap_or(1);
        let area = Area {
            x: pad,
            y,
            w: width.saturating_sub(pad * 2),
            h: row * count + inner * 2,
        };
        let edge = if typing { theme.accent } else { look.raised() };
        let line = look.px(1);
        for (inset, color) in [(0, edge), (line, look.raised())] {
            block.marks.push(Mark::Rounded {
                area: Area {
                    x: area.x + inset,
                    y: area.y + inset,
                    w: area.w.saturating_sub(inset * 2),
                    h: area.h.saturating_sub(inset * 2),
                },
                radius: look.px(RADIUS),
                color,
            });
        }
        let x = pad + inner;
        let size = fonts.size_px;
        if editor.text().is_empty() {
            let hint = look
                .text
                .ellipsize("Ask for something new\u{2026}", size, room);
            let at = (x + look.px(4), y + inner);
            self.text(block, at, &hint, size, theme.muted);
        }
        let mut top = y + inner;
        for (n, text) in rows.rows.iter().enumerate() {
            self.text(block, (x, top), text, size, theme.foreground);
            if typing && n == rows.cursor_row {
                block.marks.push(Mark::Rounded {
                    area: Area {
                        x: x + rows.cursor_x,
                        y: top,
                        w: look.px(2),
                        h: row,
                    },
                    radius: 0,
                    color: theme.accent,
                });
            }
            top += row;
        }
        let h = look.px(BUTTON_HEIGHT);
        // In the middle of the last row, which with one row is the middle of the box.
        let below = (row + inner * 2).saturating_sub(h) / 2;
        let button = Area {
            x: (area.x + area.w).saturating_sub(send + look.px(5)),
            y: area.y + area.h.saturating_sub(h + below),
            w: send,
            h,
        };
        self.button(block, button, "Ask", Target::Send);
        block.hits.push((area, Target::Ask));
        y + area.h + look.px(6)
    }

    fn asking(&self, block: &mut Block, (y, width): (u32, u32)) -> u32 {
        let look = self.look;
        let theme = &look.theme;
        let pad = look.px(PAD);
        let small = self.small();
        let stop = self.button_width("Stop");
        let running = matches!(self.model.asking, Asking::Running(_));
        let (text, color) = match &self.model.asking {
            Asking::Idle if !self.focused => {
                ("Click here or press Super+Shift+D to type", theme.muted)
            }
            Asking::Idle => (
                "Enter asks \u{b7} Tab and arrows move \u{b7} Esc closes",
                theme.muted,
            ),
            Asking::Running(text) => (text.as_str(), theme.accent),
            Asking::Answered(text) => (text.as_str(), theme.foreground),
            Asking::Failed(text) => (text.as_str(), theme.urgent),
        };
        let taken = if running { stop + look.px(GAP) } else { 0 };
        let room = width.saturating_sub(pad * 2 + taken);
        let mut top = y;
        for line in wrapped(look, text, small, room, MAX_ANSWER_LINES) {
            self.text(block, (pad, top), &line, small, color);
            top += self.line_height(small);
        }
        if running {
            let area = Area {
                x: width.saturating_sub(pad + stop),
                y,
                w: stop,
                h: look.px(BUTTON_HEIGHT),
            };
            self.button(block, area, "Stop", Target::Stop);
            top = top.max(area.y + area.h);
        }
        top + look.px(GAP)
    }

    /// What happened last, and Undo. Empty if there is nothing to say.
    fn foot(&self, width: u32) -> Block {
        let mut block = Block::default();
        let undo = self.model.lists().and_then(|l| l.undo.as_deref());
        let said = self
            .model
            .said
            .as_ref()
            .map(|(text, no)| (text.as_str(), *no));
        let not_yet = self.model.not_yet.map(|(text, _)| (text, true));
        let said = not_yet.or(said);
        let refused = said.is_some_and(|(_, refused)| refused);
        let said = said.map(|(text, _)| text);
        let Some(text) = said.or(undo).filter(|_| self.model.lists().is_some()) else {
            return block;
        };
        let look = self.look;
        let theme = &look.theme;
        let pad = look.px(PAD);
        let h = look.px(BUTTON_HEIGHT);
        let mut taken = 0;
        block.marks.push(Mark::Rounded {
            area: Area {
                w: width,
                h: look.px(1),
                ..Area::default()
            },
            radius: 0,
            color: look.raised(),
        });
        if undo.is_some() {
            let w = self.button_width("Undo");
            let area = Area {
                x: width.saturating_sub(pad + w),
                y: look.px(GAP),
                w,
                h,
            };
            self.button(&mut block, area, "Undo", Target::Undo);
            taken = w + look.px(GAP);
        }
        let color = if refused { theme.urgent } else { theme.muted };
        let small = self.small();
        let room = width.saturating_sub(pad * 2 + taken);
        let lines = wrapped(look, text, small, room, 2);
        let line = self.line_height(small);
        let tall = line * u32::try_from(lines.len()).unwrap_or(1);
        let mut y = look.px(GAP) + h.saturating_sub(tall) / 2;
        for text in lines {
            self.text(&mut block, (pad, y), &text, small, color);
            y += line;
        }
        block.height = y.max(look.px(GAP) + h) + look.px(GAP);
        block
    }
}

const fn on_screen_mark(tool: &Tool, theme: &ResolvedTheme) -> (&'static str, Color32) {
    if tool.hidden {
        ("\u{25d0} On screen, hidden now", theme.accent)
    } else if tool.on_screen {
        ("\u{25cf} On screen", theme.accent)
    } else {
        ("\u{25cb} Off screen", theme.muted)
    }
}

/// How long `tool` stays.
fn standing(tool: &Tool) -> String {
    match (tool.kept, tool.hours_left) {
        (true, _) => "In your tools".to_owned(),
        (false, Some(hours)) => format!("Closes by itself in {hours} h"),
        (false, None) => "Temporary".to_owned(),
    }
}

/// What `button` says on `tool`.
fn label(button: Button, tool: &Tool) -> &'static str {
    match button {
        Button::Screen if tool.on_screen && tool.kept => "Take off screen",
        Button::Screen if tool.on_screen => "Close",
        Button::Screen => "Show on screen",
        Button::Open => "Use here",
        Button::Keep => "Keep in my tools",
        Button::ToolsOnly => "Tools only",
        Button::KeepChange => "Keep the AI\u{2019}s change",
        Button::UndoChange => "Undo the AI\u{2019}s change",
        Button::Place => "Place",
        Button::Spot(n) => crate::widgets::place::PLACE_NAMES
            .get(n)
            .copied()
            .unwrap_or_default(),
        Button::Float if tool.floats => "Put behind",
        Button::Float => "Float",
        Button::Delete => "Delete",
        Button::Close => "Close",
        Button::Seen => "OK, I have seen it",
        Button::Restore => "Bring back",
    }
}

/// Draws `block` with its corner at `(dx, dy)`; returns where its controls and its picture are.
fn put(
    canvas: &mut Canvas<'_>,
    look: &Look,
    block: Block,
    (dx, dy): (u32, u32),
) -> (Vec<Hit>, Option<(Area, i64)>) {
    let scene = Scene {
        marks: block.marks,
        ..Scene::default()
    };
    let mut moved = Scene::default();
    moved.place(scene, dx, dy);
    moved.draw(canvas, look);
    let shift = |mut area: Area| {
        area.x += dx;
        area.y += dy;
        area
    };
    let hits = block.hits.into_iter().map(|(a, t)| (shift(a), t)).collect();
    (hits, block.well.map(|(a, id)| (shift(a), id)))
}

/// The part of `area`, drawn into the tall buffer, that shows between `top` and `bottom`.
fn clipped(area: Area, over: u32, top: u32, bottom: u32) -> Option<Area> {
    let from = area.y.max(over);
    let to = (area.y + area.h).min(over + bottom.saturating_sub(top));
    (to > from).then(|| Area {
        y: from - over + top,
        h: to - from,
        ..area
    })
}

/// Draws the picture in the middle of `well` at `strength`/255; returns where. Whatever its size,
/// nothing is painted outside: there may be a button.
fn paint_picture(canvas: &mut Canvas<'_>, well: Area, picture: &Picture, strength: u16) -> Area {
    let (w, h) = (picture.size.0.min(well.w), picture.size.1.min(well.h));
    let x = well.x + (well.w - w) / 2;
    let y = well.y + (well.h - h) / 2;
    let area = Area { x, y, w, h };
    let bytes = |pixels: u32| usize::try_from(pixels).unwrap_or(0).saturating_mul(4);
    if w == 0 || h == 0 {
        return area;
    }
    let paler: Vec<u8> = picture
        .pixels
        .chunks_exact(bytes(picture.size.0))
        .take(usize::try_from(h).unwrap_or(0))
        .flat_map(|row| row.iter().take(bytes(w)))
        .map(|v| u8::try_from(u16::from(*v) * strength / 255).unwrap_or(u8::MAX))
        .collect();
    canvas.blit_premultiplied(x, y, w, h, &paler);
    area
}

/// Draws the drawer into `pixels` (`Argb8888`, `size` in buffer pixels) and remembers in `view`
/// where its controls are. `reveal` is scrolled into view.
pub fn render(
    pixels: &mut [u8],
    (width, height): (u32, u32),
    look: &Look,
    model: &Model,
    view: &mut View,
    reveal: Option<Target>,
) {
    let size = look.size(1.0);
    let fonts = match view.fonts.take() {
        Some(fonts) if fonts.are(&look.text, &look.text, size, look.scale) => fonts,
        _ => {
            view.input = InputLayout::default();
            Fonts::new(look.text.clone(), look.text.clone(), size, look.scale)
        }
    };
    let draw = Draw {
        look,
        model,
        focused: view.focused,
    };
    let mut canvas = Canvas::new(pixels, width, height);
    canvas.fill_rect(0, 0, width, height, look.theme.background);
    let head = draw.head(view, &fonts, width);
    view.fonts = Some(fonts);
    let foot = draw.foot(width);
    let top = head.height;
    let bottom = height.saturating_sub(foot.height).max(top);
    let pad = look.px(PAD);
    let mut blocks = Vec::new();
    let mut y = 0;
    for (gap, block) in draw.body(width.saturating_sub(pad * 2)) {
        y += gap;
        let end = y + block.height;
        blocks.push((y, block));
        y = end;
    }
    view.total = y + look.px(GAP);
    view.page = bottom - top;
    if view.was_open != model.open {
        view.was_open = model.open;
        view.scroll = 0;
    }
    if let Some(target) = reveal
        && let Some((at, block)) = blocks
            .iter()
            .find(|(_, b)| b.hits.iter().any(|(_, t)| *t == target))
    {
        view.show(*at, at + block.height + look.px(GAP));
    }
    view.scroll_by(0.0);
    view.note_layout(&blocks, top, model.placing);
    (view.hits, view.wells, view.open) = (Vec::new(), Vec::new(), None);
    lists(&mut canvas, (look, model), view, blocks, (top, bottom));
    let mut hits = put(&mut canvas, look, head, (0, 0)).0;
    let foot_top = height.saturating_sub(foot.height);
    hits.extend(put(&mut canvas, look, foot, (0, foot_top)).0);
    view.hits.extend(hits);
    // The edge towards the windows says who has the keyboard, like the chat panel's.
    let (edge, color) = match (model.gate == Gate::Blackout, view.focused) {
        (true, _) => (look.px(3), look.theme.privacy_indicator),
        (false, true) => (look.px(2), look.theme.accent),
        (false, false) => (look.px(1), look.raised()),
    };
    canvas.fill_rect(width.saturating_sub(edge), 0, edge, height, color);
}

/// Paints the visible part of the lists between `top` and `bottom`.
fn lists(
    canvas: &mut Canvas<'_>,
    (look, model): (&Look, &Model),
    view: &mut View,
    blocks: Vec<(u32, Block)>,
    (top, bottom): (u32, u32),
) {
    let (width, page, scroll) = (canvas.width(), bottom - top, view.scroll);
    let seen: Vec<(u32, Block)> = blocks
        .into_iter()
        .filter(|(at, b)| at + b.height > scroll && *at < scroll + page)
        .collect();
    // Room above and below for blocks that are only partly on view.
    let over = seen.iter().map(|(_, b)| b.height).max().unwrap_or(0);
    let tall = page + over * 2;
    let stride = usize::try_from(width).unwrap_or(0) * 4;
    let mut buffer = vec![0; stride * usize::try_from(tall).unwrap_or(0)];
    let mut list = Canvas::new(&mut buffer, width, tall);
    list.fill_rect(0, 0, width, tall, look.theme.background);
    for (at, block) in seen {
        let (hits, well) = put(&mut list, look, block, (look.px(PAD), over + at - scroll));
        for (area, target) in hits {
            if let Some(area) = clipped(area, over, top, bottom) {
                view.hits.push((area, target));
            }
        }
        let Some((well, id)) = well else { continue };
        if model.open == Some(id) {
            if let Some(picture) = &model.large {
                let area = paint_picture(&mut list, well, picture, u16::from(u8::MAX));
                let y = i64::from(area.y) - i64::from(over) + i64::from(top);
                let corner = (i64::from(area.x), y);
                let area = clipped(area, over, top, bottom);
                view.open = area.map(|area| Shown { area, corner });
            }
            continue;
        }
        if let Some(picture) = model.pictures.get(&id) {
            paint_picture(&mut list, well, picture, PREVIEW_STRENGTH);
        }
        if let Some(well) = clipped(well, over, top, bottom) {
            view.wells.push((well, id));
        }
    }
    let from = stride * usize::try_from(over).unwrap_or(0);
    if let Some(shown) = buffer.get(from..) {
        canvas.blit_premultiplied(0, top, width, page, shown);
    }
}

#[cfg(test)]
mod tests;
