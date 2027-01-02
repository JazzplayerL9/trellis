//! Drawing the chat panel into a `wl_shm` buffer.
//!
//! From top to bottom: a header (title, Stop and New), the conversation, the message box, and
//! a line of key hints or the current notice. Only the lines on screen are drawn, and laid-out
//! messages are kept by id and revision, so a long conversation costs no more than a short
//! one. [`View`] keeps the scroll position; [`render`] returns where the buttons are.

use egui::Color32;

use super::card::CardBox;
use super::clean::clean_line;
use super::confirm::Card;
use super::input_layout::{InputLayout, InputRows};
use super::layout::{Fill, Fonts, Line, MessageLayout, Reads, Tone, plain_lines};
use super::listen::{Status, banner};
use super::model::{BLACKOUT_TEXT, Body, ChatModel, Message, Phase, Reply, ReplyState};
use super::selection::{Copied, Grain, Place, Selection, column_at, text_of, word_at, x_of};
use super::thread::Next;
use super::thread_bar::ThreadBar;
use crate::canvas::Canvas;
use crate::theme::ResolvedTheme;

/// Most lines the message box grows to before it scrolls.
pub const MAX_INPUT_LINES: usize = 8;

/// Something that can be clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// Start a new conversation.
    New,
    /// Go on with the other conversation.
    Switch,
    /// Stop the running reply.
    Stop,
    /// Talk, for as long as it is pressed.
    Talk,
    /// Unmute the microphone.
    Unmute,
    /// Copy the reply with this message id.
    Copy(u64),
    /// Run the proposed command with this id.
    Run(u64),
    /// Approve the proposal with this id, and the same again during this chat.
    ForChat(u64),
    /// Refuse the proposed command with this id.
    Cancel(u64),
}

/// A clickable rectangle in buffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitArea {
    /// Left, top, width, height.
    pub rect: (u32, u32, u32, u32),
    /// What it does.
    pub hit: Hit,
}

/// Which area contains buffer pixel `(x, y)`.
#[must_use]
pub fn hit_test(areas: &[HitArea], x: f64, y: f64) -> Option<Hit> {
    areas
        .iter()
        .find(|area| {
            let (left, top, w, h) = area.rect;
            x >= f64::from(left)
                && y >= f64::from(top)
                && x < f64::from(left) + f64::from(w)
                && y < f64::from(top) + f64::from(h)
        })
        .map(|area| area.hit)
}

/// A laid-out message.
#[derive(Debug, Default)]
struct Laid {
    /// The message's id; those start at 1.
    id: u64,
    revision: u64,
    layout: MessageLayout,
    height: u32,
}

/// What the panel remembers between frames.
#[derive(Debug, Default)]
pub struct View {
    laid: Vec<Laid>,
    /// Column width, scale and text size the cache was made for.
    laid_for: (u32, u32, u32),
    input: InputLayout,
    /// Distance from the end of the conversation, in buffer pixels; 0 follows new text.
    scroll: u32,
    total: u32,
    page: u32,
    /// A window has the keyboard, not the panel.
    unfocused: bool,
    /// Where the conversation was drawn last: left and top edge, and below its last row.
    shown_at: (u32, u32, u32),
    selection: Option<Selection>,
    /// By what it grows, and what the press that began it took.
    grain: Grain,
    pressed: Option<(Place, Place)>,
}

impl View {
    /// Shows whether typing goes to the panel. Returns whether that changed.
    pub const fn set_focused(&mut self, focused: bool) -> bool {
        std::mem::replace(&mut self.unfocused, !focused) == focused
    }

    /// Scrolls by `lines` text lines; positive is towards older messages.
    pub fn scroll_lines(&mut self, lines: f64, fonts: &Fonts) {
        self.scroll_px(lines * f64::from(fonts.line_height()));
    }

    /// Scrolls by most of a page; `up` is towards older messages.
    pub fn scroll_page(&mut self, up: bool) {
        let page = f64::from(self.page) * 0.85;
        self.scroll_px(if up { page } else { -page });
    }

    fn scroll_px(&mut self, delta: f64) {
        let max = self.total.saturating_sub(self.page);
        let to = (f64::from(self.scroll) + delta).clamp(0.0, f64::from(max));
        // In range by the clamp.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let to = to.round() as u32;
        self.scroll = to;
    }

    /// Goes to the oldest message.
    pub const fn scroll_to_start(&mut self) {
        self.scroll = self.total.saturating_sub(self.page);
    }

    /// Goes to the end and follows new text again.
    pub const fn scroll_to_end(&mut self) {
        self.scroll = 0;
    }

    /// Distance from the end of the conversation in buffer pixels.
    #[must_use]
    pub const fn scroll(&self) -> u32 {
        self.scroll
    }

    /// Whether message `id` is on screen as of the last frame: its top is in view, with
    /// all of it or at least half a page of it. Notes are at the top of a reply, so this
    /// is what "the user can see the note" means for the panel.
    #[must_use]
    pub fn shows(&self, id: u64) -> bool {
        // As in `paint_conversation`: a conversation shorter than the page starts at the top.
        let first = self
            .total
            .saturating_sub(self.page)
            .saturating_sub(self.scroll);
        let last = first.saturating_add(self.page);
        let mut top = 0_u32;
        for laid in &self.laid {
            let bottom = top.saturating_add(laid.height);
            if laid.id == id {
                let seen = bottom.min(last).saturating_sub(top);
                return top >= first && laid.height > 0 && seen >= laid.height.min(self.page / 2);
            }
            top = bottom;
        }
        false
    }

    /// The message lines with their ids and numbers, from the top.
    fn numbered(&self) -> impl Iterator<Item = (u64, usize, &Line)> {
        self.laid.iter().flat_map(|laid| {
            let lines = laid.layout.sections().flat_map(|section| section.iter());
            lines.enumerate().map(|(at, line)| (laid.id, at, line))
        })
    }

    /// The place in the text nearest to buffer pixel `(x, y)`. `None` without any text.
    fn place_at(&self, (x, y): (f64, f64), fonts: &Fonts) -> Option<Place> {
        let (left, top, bottom) = self.shown_at;
        let page = bottom.saturating_sub(top);
        let hidden = self.total.saturating_sub(page).saturating_sub(self.scroll);
        let y = y.clamp(f64::from(top), f64::from(bottom)) - f64::from(top) + f64::from(hidden);
        let mut below = 0.0;
        let mut last = None;
        for (message, at, line) in self.numbered() {
            below += f64::from(line.height);
            if matches!(line.reads, Reads::Gap | Reads::Nothing) {
                continue;
            }
            let place = |column| Place {
                message,
                line: at,
                column,
            };
            last = Some(place(text_of(line).len()));
            if y < below {
                // Above it, in a gap: at its start.
                let over = y < below - f64::from(line.height);
                let x = if over { 0.0 } else { x - f64::from(left) };
                return Some(place(column_at(line, x, fonts)));
            }
        }
        last
    }

    /// Whether buffer row `y` is in the conversation.
    #[must_use]
    pub fn is_text_row(&self, y: f64) -> bool {
        let (_, top, bottom) = self.shown_at;
        y >= f64::from(top) && y < f64::from(bottom)
    }

    /// A press at buffer pixel `at`, the `clicks`-th in quick succession: the selection starts
    /// there; the second takes the word, the third the paragraph.
    pub fn select_from(&mut self, at: (f64, f64), clicks: u32, fonts: &Fonts) {
        self.grain = Grain::of_clicks(clicks);
        self.pressed = self.place_at(at, fonts).map(|place| self.around(place));
        self.selection = self
            .pressed
            .map(|(anchor, head)| Selection { anchor, head });
    }

    /// What a press at `place` takes.
    fn around(&self, place: Place) -> (Place, Place) {
        match self.grain {
            Grain::Character => (place, place),
            Grain::Word => self.word(place),
            Grain::Paragraph => self.paragraph(place),
        }
    }

    fn word(&self, place: Place) -> (Place, Place) {
        let mut lines = self.numbered();
        let line = lines.find(|(id, at, _)| (*id, *at) == (place.message, place.line));
        let (from, to) = line.map_or((0, 0), |(.., line)| word_at(&text_of(line), place.column));
        let column = |column| Place { column, ..place };
        (column(from), column(to))
    }

    /// From the start of the line as it was written to its end.
    fn paragraph(&self, place: Place) -> (Place, Place) {
        let (mut from, mut to) = (place, place);
        for (_, at, line) in self.numbered().filter(|(id, ..)| *id == place.message) {
            let goes_on = matches!(line.reads, Reads::AfterSpace | Reads::InWord);
            if at <= place.line && !goes_on {
                from = Place {
                    line: at,
                    column: 0,
                    ..place
                };
            }
            if at > place.line && !goes_on {
                break;
            }
            if at >= place.line {
                to = Place {
                    line: at,
                    column: text_of(line).len(),
                    ..place
                };
            }
        }
        (from, to)
    }

    /// The pointer went on to buffer pixel `at` with the button down. Above or below the
    /// conversation it scrolls. Returns whether anything changed.
    pub fn select_to(&mut self, at: (f64, f64), fonts: &Fonts) -> bool {
        let before = (self.selection, self.scroll);
        let (_, top, bottom) = self.shown_at;
        if at.1 < f64::from(top) {
            self.scroll_lines(1.0, fonts);
        } else if at.1 >= f64::from(bottom) {
            self.scroll_lines(-1.0, fonts);
        }
        let here = self.place_at(at, fonts).map(|place| self.around(place));
        // `update` takes the selection away when its text is gone; then there is none to grow.
        if let (Some(_), Some((from, to)), Some((start, end))) =
            (self.selection, self.pressed, here)
        {
            // What the press took always stays in it.
            let (anchor, head) = if start < from {
                (to, start)
            } else {
                (from, end.max(to))
            };
            self.selection = Some(Selection { anchor, head });
        }
        before != (self.selection, self.scroll)
    }

    /// Nothing is selected any more.
    pub const fn select_nothing(&mut self) {
        self.selection = None;
    }

    /// The selected text, unless that is nothing.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection.filter(|selection| !selection.is_empty())?;
        let (from, to) = selection.ends();
        let mut copied = Copied::default();
        for (message, at, line) in self.numbered() {
            let here = (message, at);
            if here < (from.message, from.line) || here > (to.message, to.line) {
                continue;
            }
            let text = text_of(line);
            let piece = selection
                .of_line(message, at, text.len())
                .and_then(|(from, to)| text.get(from..to));
            copied.add(line.reads, piece.unwrap_or_default());
        }
        Some(copied.into_text()).filter(|text| !text.is_empty())
    }

    /// Everything has to be laid out again; the place in the conversation is kept.
    pub fn fonts_changed(&mut self) {
        self.laid_for = (0, 0, 0);
        self.input = InputLayout::default();
    }

    /// Lays out what changed, and keeps the text in view where it is if the user scrolled up.
    fn update(&mut self, messages: &[Message], width: u32, page: u32, fonts: &Fonts) {
        let key = (width, fonts.scale, fonts.size_px.to_bits());
        let again = self.laid_for != key;
        if again {
            self.laid.clear();
            self.laid_for = key;
            // Its lines are others now.
            self.selection = None;
        }
        let mut old = std::mem::take(&mut self.laid).into_iter().peekable();
        for message in messages {
            // Ids only grow, so both lists are sorted by id.
            while old.next_if(|l| l.id < message.id).is_some() {}
            let mut laid = old.next_if(|l| l.id == message.id).unwrap_or_default();
            if laid.id != message.id || laid.revision != message.revision {
                laid.layout.update(message, width, fonts);
                (laid.id, laid.revision) = (message.id, message.revision);
                laid.height = laid
                    .layout
                    .sections()
                    .flat_map(|section| section.iter())
                    .fold(0, |sum: u32, l| sum.saturating_add(l.height));
            }
            self.laid.push(laid);
        }
        if let Some(selection) = self.selection
            && !self.laid.iter().any(|l| l.id == selection.anchor.message)
        {
            self.selection = None;
        }
        let total = self
            .laid
            .iter()
            .fold(0, |sum: u32, l| sum.saturating_add(l.height));
        if again {
            // The same share of the conversation is below as before.
            let scroll = u64::from(self.scroll) * u64::from(total) / u64::from(self.total.max(1));
            self.scroll = u32::try_from(scroll).unwrap_or(u32::MAX);
        } else if self.scroll > 0 {
            self.scroll = self.scroll.saturating_add(total).saturating_sub(self.total);
        }
        (self.total, self.page) = (total, page);
        self.scroll = self.scroll.min(total.saturating_sub(page));
    }
}

/// A frame being drawn.
pub(super) struct Painter<'p, 'c> {
    pub(super) canvas: Canvas<'c>,
    pub(super) theme: &'p ResolvedTheme,
    pub(super) fonts: &'p Fonts,
    areas: Vec<HitArea>,
}

impl Painter<'_, '_> {
    const fn tone(&self, tone: Tone) -> Color32 {
        match tone {
            Tone::Normal => self.theme.foreground,
            Tone::Muted => self.theme.muted,
            Tone::Accent => self.theme.accent,
            Tone::Urgent => self.theme.urgent,
        }
    }

    /// Draws text whose line box starts at `top`, returning its width.
    pub(super) fn text(&mut self, x: u32, top: u32, text: &str, code: bool, color: Color32) -> u32 {
        let face = self.fonts.face(code);
        // One baseline for both fonts, so mixed lines sit straight.
        let ascent = self.fonts.body.metrics(self.fonts.size_px).ascent;
        face.draw(
            &mut self.canvas,
            x,
            top.saturating_add(ascent),
            text,
            self.fonts.size_px,
            color,
        )
    }

    /// A small rounded button ending at `right`; returns its left edge.
    pub(super) fn button(
        &mut self,
        right: u32,
        top: u32,
        label: &str,
        color: Color32,
        hit: Hit,
    ) -> u32 {
        let pad = self.fonts.px(8);
        let w = self
            .fonts
            .width(label, false)
            .saturating_add(pad.saturating_mul(2));
        let h = self.fonts.line_height().saturating_add(self.fonts.px(4));
        let x = right.saturating_sub(w);
        self.rounded((x, top, w, h), 6, self.theme.panel_surface());
        self.text(
            x.saturating_add(pad),
            top.saturating_add(self.fonts.px(3)),
            label,
            false,
            color,
        );
        self.areas.push(HitArea {
            rect: (x, top, w, h),
            hit,
        });
        x
    }

    pub(super) fn rounded(
        &mut self,
        (x, y, w, h): (u32, u32, u32, u32),
        radius: u32,
        color: Color32,
    ) {
        #[allow(clippy::cast_precision_loss)]
        let radius = self.fonts.px(radius) as f32;
        self.canvas.fill_rounded_rect(x, y, w, h, radius, color);
    }

    /// Draws `lines` from `y` down and returns where they end.
    pub(super) fn lines(&mut self, left: u32, mut y: u32, lines: &[Line]) -> u32 {
        for line in lines {
            self.line(left, i64::from(y), line);
            y = y.saturating_add(line.height);
        }
        y
    }

    /// Draws `rows` in the code font, each character by itself, and returns where they end.
    pub(super) fn exact(
        &mut self,
        (left, mut y): (u32, u32),
        rows: &[String],
        color: Color32,
    ) -> u32 {
        for row in rows {
            let mut x = left;
            for ch in row.chars() {
                let mut buffer = [0; 4];
                let ch = ch.encode_utf8(&mut buffer);
                self.text(x, y, ch, true, color);
                x = x.saturating_add(self.fonts.width(ch, true));
            }
            y = y.saturating_add(self.fonts.line_height());
        }
        y
    }

    /// A line whose top is `y` (possibly above the canvas), in the column starting at `left`.
    pub(super) fn line(&mut self, left: u32, y: i64, line: &Line) {
        // Partly hidden lines at the top are covered by the header, drawn later; the canvas
        // cannot draw at negative positions, so those are skipped.
        let Ok(top) = u32::try_from(y) else {
            return;
        };
        for span in &line.spans {
            let color = self.tone(span.tone);
            let x = left.saturating_add(span.x);
            self.text(x, top, &span.text, span.code, color);
            if span.bold {
                // One font weight is loaded; drawing twice, one pixel apart, thickens it.
                let x = x.saturating_add(self.fonts.scale);
                self.text(x, top, &span.text, span.code, color);
            }
        }
    }
}

/// The conversation between `top` and `bottom`.
fn paint_conversation(
    p: &mut Painter<'_, '_>,
    view: &View,
    (left, width): (u32, u32),
    (top, bottom): (u32, u32),
) {
    let page = bottom.saturating_sub(top);
    // A conversation shorter than the page starts at the top.
    let hidden = view.total.saturating_sub(page).saturating_sub(view.scroll);
    let mut y = i64::from(top) - i64::from(hidden);
    for laid in &view.laid {
        if y >= i64::from(bottom) {
            break;
        }
        if y + i64::from(laid.height) <= i64::from(top) {
            y += i64::from(laid.height);
            continue;
        }
        let mut number = 0_usize;
        for section in laid.layout.sections() {
            let height: i64 = section.iter().map(|l| i64::from(l.height)).sum();
            if y < i64::from(bottom) && y + height > i64::from(top) {
                let selected = (view.selection, number);
                paint_section(
                    p,
                    section,
                    y,
                    (laid.id, selected),
                    (left, width),
                    (top, bottom),
                );
            }
            y += height;
            number = number.saturating_add(section.len());
        }
    }
}

/// The lines of one section of message `id`, the first at `y` and number `first` of the message,
/// clipped to `top..bottom`.
fn paint_section(
    p: &mut Painter<'_, '_>,
    lines: &[Line],
    mut y: i64,
    (id, (selection, first)): (u64, (Option<Selection>, usize)),
    (left, width): (u32, u32),
    (top, bottom): (u32, u32),
) {
    let theme = p.theme;
    let mut line_y = y;
    // Backgrounds first: one rounded box per run of lines with the same fill.
    for run in lines.chunk_by(|a, b| a.fill == b.fill) {
        let height: i64 = run.iter().map(|l| i64::from(l.height)).sum();
        let color = match run.first().map(|l| l.fill) {
            Some(Fill::User) => Some(theme.panel_surface()),
            Some(Fill::Code) => Some(code_surface(theme)),
            _ => None,
        };
        let from = line_y.max(i64::from(top));
        let to = (line_y + height).min(i64::from(bottom));
        if let (Some(color), Ok(from), Ok(h)) =
            (color, u32::try_from(from), u32::try_from(to - from))
            && h > 0
        {
            p.rounded((left, from, width, h), 6, color);
        }
        line_y += height;
    }
    for (at, line) in lines.iter().enumerate() {
        let below = y + i64::from(line.height);
        if below > i64::from(top) && y < i64::from(bottom) {
            if let Some(selection) = selection {
                let number = first.saturating_add(at);
                let rows = (y.max(i64::from(top)), below.min(i64::from(bottom)));
                paint_selected(
                    p,
                    line,
                    selection.of_line(id, number, text_of(line).len()),
                    left,
                    rows,
                );
            }
            p.line(left, y, line);
            if line.copy
                && let Ok(row) = u32::try_from(y)
                && row >= top
                && below <= i64::from(bottom)
            {
                paint_copy(p, left.saturating_add(width), row, line.height, id);
            }
        }
        y = below;
    }
}

/// Marks the bytes `part` of `line` as selected, in the rows `from..to`.
fn paint_selected(
    p: &mut Painter<'_, '_>,
    line: &Line,
    part: Option<(usize, usize)>,
    left: u32,
    (from, to): (i64, i64),
) {
    let Some((start, end)) = part else {
        return;
    };
    if matches!(line.reads, Reads::Gap | Reads::Nothing) {
        return;
    }
    let (start, end) = (x_of(line, start, p.fonts), x_of(line, end, p.fonts));
    if let (Ok(top), Ok(height)) = (u32::try_from(from), u32::try_from(to - from)) {
        let (x, width) = (left.saturating_add(start), end.saturating_sub(start));
        p.canvas
            .fill_rect(x, top, width, height, selected_surface(p.theme));
    }
}

/// Behind selected text: a third of the way from the background to the accent.
fn selected_surface(theme: &ResolvedTheme) -> Color32 {
    let (back, front) = (theme.background, theme.accent);
    let mix = |back: u8, front: u8| {
        let sum = u16::from(back) * 2 + u16::from(front);
        u8::try_from(sum / 3).unwrap_or(u8::MAX)
    };
    Color32::from_rgb(
        mix(back.r(), front.r()),
        mix(back.g(), front.g()),
        mix(back.b(), front.b()),
    )
}

fn paint_copy(p: &mut Painter<'_, '_>, right: u32, top: u32, height: u32, id: u64) {
    let w = p.fonts.width("copy", false);
    let x = right.saturating_sub(w);
    p.text(x, top, "copy", false, p.theme.muted);
    p.areas.push(HitArea {
        rect: (x, top, w, height),
        hit: Hit::Copy(id),
    });
}

/// Behind code: darker than the panel, so it differs from the user's messages.
pub(super) fn code_surface(theme: &ResolvedTheme) -> Color32 {
    let darker = |c: u8| c.saturating_sub(10);
    let bg = theme.background;
    Color32::from_rgb(darker(bg.r()), darker(bg.g()), darker(bg.b()))
}

/// Whether the newest reply is still being written.
fn is_answering(model: &ChatModel) -> bool {
    model.phase() == Phase::Running
        && matches!(
            model.messages().last().map(|m| &m.body),
            Some(Body::Reply(Reply {
                state: ReplyState::Running,
                ..
            }))
        )
}

/// Longest title in the header, so that it stays clear of the buttons.
const MAX_TITLE_CHARS: usize = 28;

fn header_height(fonts: &Fonts) -> u32 {
    fonts.line_height().saturating_add(fonts.px(22))
}

/// Draws the header.
fn paint_header(p: &mut Painter<'_, '_>, model: &ChatModel, width: u32) {
    let pad = p.fonts.px(14);
    let height = header_height(p.fonts);
    let theme = p.theme;
    p.canvas.fill_rect(0, 0, width, height, theme.background);
    let text_top = p.fonts.px(11);
    let button_top = p.fonts.px(8);
    match model.workshop() {
        // Its name is hidden with the conversation.
        Some(folder) if !model.blackout() => {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            let title = clean_line(&format!("Workshop: {name}"), MAX_TITLE_CHARS);
            p.text(pad, text_top, &title, false, theme.accent);
        }
        _ => {
            p.text(pad, text_top, "Trellis", false, theme.foreground);
        }
    }
    if !model.blackout() {
        let mut right = width.saturating_sub(pad);
        if !model.messages().is_empty() {
            right = p
                .button(right, button_top, "New", theme.muted, Hit::New)
                .saturating_sub(p.fonts.px(8));
        }
        if is_answering(model) {
            right = p
                .button(right, button_top, "Stop", theme.urgent, Hit::Stop)
                .saturating_sub(p.fonts.px(8));
        }
        if model.can_listen {
            let color = if matches!(model.listen, Status::Recording { .. }) {
                theme.urgent
            } else {
                theme.muted
            };
            p.button(right, button_top, "Hold to talk", color, Hit::Talk);
        }
    }
    let rule = height.saturating_sub(p.fonts.px(1));
    p.canvas
        .fill_rect(0, rule, width, p.fonts.px(1), theme.panel_surface());
}

/// The message box and the footer, placed but not drawn.
struct InputBox<'t> {
    rows: InputRows<'t>,
    /// Where they start, a little above the box.
    start: u32,
    box_top: u32,
    box_h: u32,
    box_w: u32,
    footer_top: u32,
    /// Whether typing goes to it.
    focused: bool,
}

impl<'t> InputBox<'t> {
    fn new(
        model: &'t ChatModel,
        layout: &mut InputLayout,
        fonts: &Fonts,
        (width, height): (u32, u32),
    ) -> Self {
        let inner = fonts.px(9);
        let row = fonts.line_height();
        let box_w = width.saturating_sub(fonts.px(14).saturating_mul(2));
        let text_w = box_w.saturating_sub(inner.saturating_mul(2) + fonts.px(2));
        let rows = layout.update(
            model.editor.text(),
            model.editor.cursor(),
            text_w,
            fonts,
            MAX_INPUT_LINES,
        );
        let count = u32::try_from(rows.rows.len()).unwrap_or(1);
        let box_h = row
            .saturating_mul(count)
            .saturating_add(inner.saturating_mul(2));
        let footer_top = height.saturating_sub(row.saturating_add(fonts.px(8)));
        let box_top = footer_top.saturating_sub(box_h.saturating_add(fonts.px(6)));
        Self {
            rows,
            start: box_top.saturating_sub(fonts.px(8)),
            box_top,
            box_h,
            box_w,
            footer_top,
            focused: true,
        }
    }
}

/// Draws the message box and the footer.
fn paint_input(
    p: &mut Painter<'_, '_>,
    model: &ChatModel,
    input: &InputBox<'_>,
    (width, height): (u32, u32),
) {
    let theme = p.theme;
    let pad = p.fonts.px(14);
    let inner = p.fonts.px(9);
    let row = p.fonts.line_height();
    let (start, box_top, focused) = (input.start, input.box_top, input.focused);
    p.canvas.fill_rect(
        0,
        start,
        width,
        height.saturating_sub(start),
        theme.background,
    );
    p.rounded(
        (pad, box_top, input.box_w, input.box_h),
        8,
        theme.panel_surface(),
    );
    let x = pad.saturating_add(inner);
    let line_top = |i: usize| {
        box_top
            .saturating_add(inner)
            .saturating_add(row.saturating_mul(u32::try_from(i).unwrap_or(0)))
    };
    if model.editor.text().is_empty() {
        let after_cursor = x.saturating_add(p.fonts.px(4));
        p.text(
            after_cursor,
            line_top(0),
            if model.workshop().is_some() {
                "Ask about this project\u{2026}"
            } else {
                "Ask anything\u{2026}"
            },
            false,
            theme.muted,
        );
    }
    let color = if focused {
        theme.foreground
    } else {
        theme.muted
    };
    for (i, line) in input.rows.rows.iter().enumerate() {
        p.text(x, line_top(i), line, false, color);
    }
    if focused {
        p.canvas.fill_rect(
            x.saturating_add(input.rows.cursor_x),
            line_top(input.rows.cursor_row),
            p.fonts.px(2),
            row,
            theme.accent,
        );
    }
    let (hint, color) = model.notice().map_or_else(
        || {
            let hint = if !focused {
                "Click here or press Super+Space to type"
            } else if model.phase() == Phase::Idle {
                "Enter sends \u{b7} hold Ctrl+Space to talk \u{b7} Esc closes"
            } else {
                "Ctrl+. stops \u{b7} Esc closes, the reply goes on"
            };
            (hint, theme.muted)
        },
        |notice| (notice, theme.accent),
    );
    let hint = p.fonts.body.ellipsize(hint, p.fonts.size_px, input.box_w);
    p.text(pad, input.footer_top, &hint, false, color);
}

/// Draws the whole panel into `pixels` (`width × height` buffer pixels, `Argb8888`), with
/// `card` above the message box, and returns its clickable areas.
pub fn render(
    pixels: &mut [u8],
    (width, height): (u32, u32),
    theme: &ResolvedTheme,
    fonts: &Fonts,
    (model, card): (&ChatModel, Option<&Card>),
    view: &mut View,
) -> Vec<HitArea> {
    let mut p = Painter {
        canvas: Canvas::new(pixels, width, height),
        theme,
        fonts,
        areas: Vec::new(),
    };
    p.canvas.fill_rect(0, 0, width, height, theme.background);
    let pad = fonts.px(14);
    let column = width.saturating_sub(pad.saturating_mul(2));
    if model.blackout() {
        view.selection = None;
        // The conversation may be about what the user is hiding, so it is not shown either.
        paint_header(&mut p, model, width);
        let mut y = i64::from(header_height(fonts).saturating_add(fonts.px(26)));
        let hint = if model.is_claimed() {
            "If it is off by now, press Esc and open this panel again."
        } else {
            "Super+Shift+P turns it off."
        };
        let text = format!("{BLACKOUT_TEXT}\n{hint}");
        let indent = fonts.px(10);
        let room = column.saturating_sub(indent.saturating_mul(2));
        for line in &plain_lines(&text, Tone::Normal, room, fonts) {
            p.line(pad.saturating_add(indent), y, line);
            y += i64::from(line.height);
        }
        p.canvas
            .fill_rect(0, 0, fonts.px(3), height, theme.privacy_indicator);
        return Vec::new();
    }
    let header = header_height(fonts);
    let mut input_layout = std::mem::take(&mut view.input);
    let input = InputBox {
        focused: !view.unfocused,
        ..InputBox::new(model, &mut input_layout, fonts, (width, height))
    };
    view.input = input_layout;
    let banner = banner::Banner::new(&model.listen, width, input.start, fonts);
    // Not beside a proposal: its buttons keep their place, and nothing changes meanwhile.
    let thread = card.is_none().then_some(&model.thread);
    let bar = ThreadBar::new(thread, width, banner.top, fonts);
    let top = header.saturating_add(fonts.px(8));
    let card = card.map(|card| {
        let room = bar.top.saturating_sub(top);
        CardBox::new(card, fonts, column, room)
    });
    let below = card.as_ref().map_or(0, |card| card.height);
    let bottom = bar.top.saturating_sub(below);
    view.update(model.messages(), column, bottom.saturating_sub(top), fonts);
    if model.messages().is_empty() {
        let hint = match (model.workshop().is_some(), model.is_fresh()) {
            (true, true) => "New conversation about this project. /chat goes back.",
            (true, false) => {
                "The AI can work on the files in this folder and has nothing else: no web, no \
                 screen. The conversation continues from last time. /chat goes back."
            }
            (false, true) => "New conversation.",
            (false, false) if model.thread.next() != Next::Same => "Ask about what you are doing.",
            (false, false) => {
                "Ask about what you are doing. The conversation continues from last time."
            }
        };
        let mut y = i64::from(top);
        for line in &plain_lines(hint, Tone::Muted, column, fonts) {
            p.line(pad, y, line);
            y += i64::from(line.height);
        }
    }
    view.shown_at = (pad, top, bottom);
    paint_conversation(&mut p, view, (pad, column), (top, bottom));
    let copies = std::mem::take(&mut p.areas);
    // Drawn over the conversation, to cover lines cut by their edges.
    paint_header(&mut p, model, width);
    paint_input(&mut p, model, &input, (width, height));
    if let Some(card) = &card {
        // Over what the conversation left of its last line.
        p.canvas
            .fill_rect(0, bottom, width, below, theme.background);
        card.paint(&mut p, (pad, bottom, column));
    }
    bar.paint(&mut p, width);
    banner.paint(&mut p, &model.listen, width);
    // The edge is lit while the panel has the keyboard.
    let (edge, color) = if view.unfocused {
        (1, theme.panel_surface())
    } else {
        (2, theme.accent)
    };
    p.canvas.fill_rect(0, 0, fonts.px(edge), height, color);
    // Buttons drawn over the conversation win.
    p.areas.extend(copies);
    p.areas
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use trellis_proto::TrellisConfig;
    use trellis_proto::ai_events::AiEvent;
    use trellis_proto::config::AiProvider;

    use super::*;
    use crate::text::{TextError, test_renderer};

    const W: u32 = 440;
    const H: u32 = 600;

    struct Rig {
        fonts: Fonts,
        theme: ResolvedTheme,
        view: View,
        model: ChatModel,
        pixels: Vec<u8>,
        areas: Vec<HitArea>,
        scale: u32,
        width: u32,
        height: u32,
        card: Option<Card>,
    }

    impl Rig {
        fn new(scale: u32) -> Result<Self, TextError> {
            let face = Arc::new(test_renderer()?);
            #[allow(clippy::cast_precision_loss)]
            let size = 16.0 * scale as f32;
            Ok(Self {
                fonts: Fonts::new(Arc::clone(&face), face, size, scale),
                theme: ResolvedTheme::from_config(&TrellisConfig::default().theme),
                view: View::default(),
                model: ChatModel::default(),
                pixels: Vec::new(),
                areas: Vec::new(),
                scale,
                width: W,
                height: H,
                card: None,
            })
        }

        fn draw(&mut self) {
            let (w, h) = (self.width * self.scale, self.height * self.scale);
            self.pixels = vec![0; usize::try_from(w * h * 4).unwrap_or(0)];
            self.areas = render(
                &mut self.pixels,
                (w, h),
                &self.theme,
                &self.fonts,
                (&self.model, self.card.as_ref()),
                &mut self.view,
            );
        }

        /// Asks "q" and answers it with `reply`.
        fn exchange(&mut self, reply: &str) {
            self.model.editor.insert("q");
            let _ = self.model.submit();
            self.model.apply(AiEvent::Done {
                provider: Some(AiProvider::Claude),
                result: reply.to_owned(),
                cost_usd: None,
            });
            self.model.run_ended("");
        }

        /// Pixels of `color` in rows `from..to`.
        fn count(&mut self, color: Color32, (from, to): (u32, u32)) -> usize {
            let w = self.width * self.scale;
            let canvas = Canvas::new(&mut self.pixels, w, self.height * self.scale);
            (from..to)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|(x, y)| {
                    canvas.pixel(*x, *y) == Some([color.b(), color.g(), color.r(), color.a()])
                })
                .count()
        }

        fn area(&self, hit: Hit) -> Option<(u32, u32, u32, u32)> {
            self.areas.iter().find(|a| a.hit == hit).map(|a| a.rect)
        }
    }

    #[test]
    fn an_empty_panel_has_a_box_a_cursor_and_no_buttons() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.draw();
        let accent = rig.theme.accent;
        assert_eq!(rig.areas, []);
        let row = usize::try_from(rig.fonts.line_height()).unwrap_or(0);
        let edge = usize::try_from(2 * H).unwrap_or(0);
        assert_eq!(
            rig.count(accent, (0, H)),
            edge + row * 2,
            "the lit edge and the 2 px cursor"
        );
        // While a window has the keyboard there is neither.
        assert!(rig.view.set_focused(false));
        assert!(!rig.view.set_focused(false), "no change");
        rig.draw();
        assert_eq!(rig.count(accent, (0, H)), 0);
        assert!(rig.view.set_focused(true));
        let surface = rig.theme.panel_surface();
        assert!(rig.count(surface, (H - 100, H)) > 5_000, "the message box");
        Ok(())
    }

    #[test]
    fn the_message_box_grows_to_its_limit_and_shows_the_cursor() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        let mut sizes = Vec::new();
        for lines in [1, 3, MAX_INPUT_LINES, MAX_INPUT_LINES + 20] {
            rig.model = ChatModel::default();
            rig.model.editor.insert(&vec!["a"; lines].join("\n"));
            rig.draw();
            let surface = rig.theme.panel_surface();
            sizes.push(rig.count(surface, (100, H)));
            let accent = rig.theme.accent;
            let edge = usize::try_from(2 * (H - 100)).unwrap_or(0);
            assert!(
                rig.count(accent, (100, H)) > edge,
                "cursor with {lines} lines"
            );
        }
        assert!(sizes.is_sorted_by(|a, b| a <= b), "{sizes:?}");
        assert!(sizes.first() < sizes.get(1) && sizes.get(1) < sizes.get(2));
        assert_eq!(sizes.get(2), sizes.get(3), "then it scrolls");
        Ok(())
    }

    #[test]
    fn buttons_appear_when_they_do_something() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.model.editor.insert("q");
        assert!(rig.model.submit().is_some());
        rig.draw();
        assert!(rig.area(Hit::Stop).is_some() && rig.area(Hit::New).is_some());
        rig.model.apply(AiEvent::Text { text: "Hi".into() });
        rig.model.stop();
        rig.draw();
        assert!(rig.area(Hit::Stop).is_none(), "already stopping");
        let id = rig.model.messages().last().map_or(0, |m| m.id);
        let copy = rig.area(Hit::Copy(id));
        assert!(copy.is_some());
        let (x, y, w, h) = copy.unwrap_or_default();
        let inside = |px: u32, py: u32| hit_test(&rig.areas, f64::from(px), f64::from(py));
        assert_eq!(inside(x, y), Some(Hit::Copy(id)));
        assert_eq!(inside(x + w - 1, y + h - 1), Some(Hit::Copy(id)));
        assert_eq!(inside(x + w, y), None);
        assert_eq!(inside(x, y + h), None);
        Ok(())
    }

    #[test]
    fn the_bar_says_where_a_question_goes_and_makes_way_for_a_proposal() -> Result<(), TextError> {
        use trellis_proto::ai_conversation::Kept;
        use trellis_proto::clock::Clock;
        let mut rig = Rig::new(1)?;
        rig.exchange("Hi");
        rig.draw();
        assert!(rig.area(Hit::Switch).is_none());
        let input = |rig: &Rig| rig.area(Hit::Talk).or_else(|| rig.area(Hit::New));
        let header = input(&rig);
        let now = Clock::now();
        let day = |days: u64| std::time::Duration::from_hours(24 * days);
        let limit = Some(std::time::Duration::from_mins(30));
        for (days, button) in [(3, false), (1, true)] {
            let kept = Kept {
                current: now.wall.checked_sub(day(days)),
                ..Kept::default()
            };
            let later = Clock {
                steady: now.steady + day(days),
                wall: now.wall,
            };
            rig.model.thread.look(kept, limit, later);
            rig.draw();
            assert_eq!(rig.area(Hit::Switch).is_some(), button);
            assert_eq!(input(&rig), header, "nothing else moves");
        }
        let surface = rig.theme.panel_surface();
        let bar = rig.count(surface, (H / 2, H));
        rig.card = card("ls");
        rig.draw();
        assert!(rig.area(Hit::Switch).is_none());
        rig.card = None;
        rig.model.set_blackout(true);
        rig.draw();
        assert_eq!(rig.areas.len(), 0);
        assert!(rig.count(surface, (H / 2, H)) < bar);
        Ok(())
    }

    fn card(command: &str) -> Option<Card> {
        card_in(command, "/home/me")
    }

    fn card_in(command: &str, dir: &str) -> Option<Card> {
        let what = trellis_proto::terminal_command::TerminalCommand {
            command: command.to_owned(),
            dir: dir.to_owned(),
        };
        card_of(trellis_proto::confirm::Proposal::TerminalCommand(what))
    }

    fn card_of(what: trellis_proto::confirm::Proposal) -> Option<Card> {
        let offer = trellis_proto::confirm::Offer {
            id: 5,
            what,
            origin: trellis_proto::confirm::Origin::Question("t".to_owned()),
            expires_in_ms: 60_000,
        };
        Card::new(offer, ("t", "q"), trellis_proto::clock::Clock::now())
    }

    #[test]
    fn the_card_says_when_only_a_click_approves() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        let mut shown = Vec::new();
        for click_only in [false, true] {
            rig.card = card("ls").map(|card| card.with_click_only(click_only));
            rig.draw();
            assert!(rig.area(Hit::Run(5)).is_some());
            shown.push(rig.pixels.clone());
        }
        assert_ne!(shown.first(), shown.last());
        Ok(())
    }

    /// Overwriting `path`, which adds the line `line`.
    fn overwrite(path: &str, line: &str) -> Option<Card> {
        use trellis_proto::file_change::{ChangedLine, FileChange, LineChange};
        use trellis_proto::workshop_call::{FileContent, OldFile, WorkshopCall, WorkshopStep};
        let first = ChangedLine {
            added: true,
            text: line.to_owned(),
        };
        card_of(trellis_proto::confirm::Proposal::WorkshopCall(
            WorkshopCall {
                project: "/home/me/lamp".to_owned(),
                path: path.to_owned(),
                step: WorkshopStep::Overwrite {
                    content: FileContent {
                        bytes: 5,
                        sha256: "ab".repeat(32),
                    },
                    replaces: OldFile {
                        size: 7,
                        kept: Some("/home/me/kept".to_owned()),
                    },
                    change: FileChange::Lines(LineChange {
                        added: 4,
                        removed: 0,
                        first: vec![first; 4],
                    }),
                    runnable: false,
                },
                digest: "0".repeat(64),
            },
        ))
    }

    /// The changed lines are in a box of their own, and the first thing to go if there is no
    /// room; the rest of the card can still be read and approved.
    #[test]
    fn changed_lines_are_shown_apart_or_said_to_be_left_out() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        let code = code_surface(&rig.theme);
        // The widest letters there are: a real line needs far less room.
        let mut drawn = |height, line: &str| {
            rig.height = height;
            rig.card = overwrite("a.md", line);
            rig.draw();
            let approve = rig.area(Hit::Run(5)).is_some();
            (rig.count(code, (0, height)), approve)
        };
        let long = "W".repeat(100);
        let ((empty, a), (short, b)) = (drawn(900, ""), drawn(900, "WWW"));
        let ((all, c), (left_out, d)) = (drawn(1200, &long), drawn(900, &long));
        assert!(a && b && c && d, "every one can be approved");
        assert!(
            empty > short,
            "{empty} {short}: the lines are drawn in the box"
        );
        assert!(all > short, "{all} {short}: with all their rows");
        // Then there is only the box for the name, a row high.
        assert!(left_out * 3 < short, "{left_out} {short}");
        Ok(())
    }

    /// The card with the most on it: a print whose file uses as many macros as may be.
    #[test]
    fn the_fullest_print_card_fits_a_laptop() -> Result<(), TextError> {
        use trellis_proto::printer_call::{
            Differing, MAX_FIRST_CALL, MAX_OWN_COMMANDS, MacroCalls, Origin, PrintFile, PrinterAct,
            PrinterCall,
        };
        use trellis_proto::workshop_call::{FileContent, WorkshopCall, WorkshopStep};
        let mut rig = Rig::new(1)?;
        rig.height = 900;
        let own = MacroCalls {
            name: "TIMELAPSE_TAKE_FRAME".to_owned(),
            first: format!("{:X<MAX_FIRST_CALL$}", "TIMELAPSE_TAKE_FRAME "),
            times: 1200,
            differing: Vec::new(),
            respelled: false,
        };
        // One of them is called for each layer.
        let mut own_commands = vec![own; MAX_OWN_COMMANDS];
        if let Some(own) = own_commands.first_mut() {
            own.first = "TIMELAPSE_TAKE_FRAME LAYER=1".to_owned();
            own.differing = vec![Differing {
                name: "LAYER".to_owned(),
                range: Some(["1", "1200"].map(str::to_owned)),
                sometimes: false,
            }];
        }
        let act = PrinterAct::Print {
            file: "trellis/lamp foot, upper half_0.2mm_ABS_4h12m.gcode".to_owned(),
            content: FileContent {
                bytes: 48_000_000,
                sha256: "ab".repeat(32),
            },
            does: PrintFile {
                nozzle: Some(245),
                bed: Some(100),
                own_commands,
                unchecked: false,
            },
            origin: Origin::Stored,
            minutes: Some(252),
        };
        let call = WorkshopCall {
            project: "/home/me/lamp".to_owned(),
            path: String::new(),
            step: WorkshopStep::Printer(PrinterCall {
                printer: "voron-a".to_owned(),
                act,
            }),
            digest: "0".repeat(64),
        };
        assert_eq!(call.validate(), Ok(()));
        rig.card = card_of(trellis_proto::confirm::Proposal::WorkshopCall(call));
        rig.draw();
        assert!(rig.area(Hit::Run(5)).is_some());
        Ok(())
    }

    #[test]
    fn the_largest_scene_can_be_approved() -> Result<(), TextError> {
        use trellis_proto::confirm::Proposal;
        use trellis_proto::scene_plan::{
            MAX_PLAN_BYTES, STAMP_LEN, SavePlan, SceneOffer, ScenePlan,
        };
        // Nine workspaces, and lines that fill their last row well or badly.
        for length in 4..=MAX_PLAN_BYTES / 9 {
            let line = |n: usize| {
                let mut line = format!("{n}: {}", "Editor (ed), ".repeat(8));
                line.truncate(length);
                line
            };
            let plan = ScenePlan {
                scene: "work".to_owned(),
                places: (1..=9).map(line).collect(),
                leaves_out: true,
                opens: true,
                pinned: true,
                stamp: "0".repeat(STAMP_LEN),
            };
            assert_eq!(plan.validate(), Ok(()));
            let save = SavePlan {
                name: "W".repeat(60),
                plan: plan.clone(),
                replaces: true,
            };
            let start = SceneOffer {
                plan,
                standing: true,
            };
            for what in [Proposal::StartScene(start), Proposal::SaveScene(save)] {
                let mut rig = Rig::new(1)?;
                rig.height = 900;
                rig.card = card_of(what);
                rig.draw();
                assert!(rig.area(Hit::Run(5)).is_some(), "{length}");
            }
        }
        Ok(())
    }

    /// Opening a folder with the longest texts a card for one can have, but `path`.
    fn folder_card(place: trellis_proto::documents::DocumentPlace, path: &str) -> Option<Card> {
        use trellis_proto::documents::{Document, DocumentOffer, DocumentRisk, OpenAs};
        card_of(trellis_proto::confirm::Proposal::OpenDocument(
            DocumentOffer {
                after_web: false,
                document: Document {
                    path: path.to_owned(),
                    app: "org.kde.dolphin".to_owned(),
                    app_name: "Dolphin".to_owned(),
                    risk: DocumentRisk::None,
                    place,
                    how: OpenAs::Folder,
                    options: vec!["--new-window".to_owned()],
                    stamp: String::new(),
                    folder_stamp: "4:5".to_owned(),
                },
                standing: false,
            },
        ))
    }

    #[test]
    fn only_a_card_that_says_what_it_covers_offers_the_whole_chat() -> Result<(), TextError> {
        use trellis_proto::documents::DocumentPlace;
        let mut rig = Rig::new(1)?;
        rig.card = card("ls");
        rig.draw();
        assert!(rig.area(Hit::Run(5)).is_some() && rig.area(Hit::ForChat(5)).is_none());
        for (place, offered) in [
            (DocumentPlace::Home, true),
            (DocumentPlace::Synced, false),
            (DocumentPlace::Trusted, true),
        ] {
            rig.card = folder_card(place, "/home/me/Documents/letters");
            rig.draw();
            let run = rig.area(Hit::Run(5));
            let chat = rig.area(Hit::ForChat(5));
            assert_eq!(
                (run.is_some(), chat.is_some()),
                (true, offered),
                "{place:?}"
            );
        }
        Ok(())
    }

    /// In large and small panels: the buttons are apart and inside it, the third is there only
    /// with the other two, and the longest command fits nowhere that a folder's card does not.
    #[test]
    fn three_buttons_fit_wherever_a_command_does() -> Result<(), TextError> {
        let place = trellis_proto::documents::DocumentPlace::Home;
        for scale in [1, 2] {
            let mut rig = Rig::new(scale)?;
            let mut shown = 0;
            // Narrow ones are high, so that only the width decides there.
            for (width, height) in [
                (W, 440),
                (W, 560),
                (W, H),
                (360, 900),
                (280, 1_200),
                (200, 1_600),
                (160, 2_000),
            ] {
                (rig.width, rig.height) = (width, height);
                rig.card = card(&"W".repeat(200));
                rig.draw();
                let command = rig.area(Hit::Run(5)).is_some();
                rig.card = folder_card(place, "/home/me/Documents/letters");
                rig.draw();
                let at = format!("{width}x{height} at {scale}");
                let [run, chat, cancel] =
                    [Hit::Run(5), Hit::ForChat(5), Hit::Cancel(5)].map(|hit| rig.area(hit));
                assert!(!command || run.is_some(), "{at}");
                assert!(chat.is_some() || width < W || height < 560, "{at}");
                let (Some(run), Some(chat)) = (run, chat) else {
                    assert_eq!(chat, None, "{at}");
                    continue;
                };
                shown += 1;
                let cancel = cancel.unwrap_or_default();
                assert!(chat.0 > 0 && chat.0 + chat.2 < run.0, "{at}");
                assert!(run.0 + run.2 < cancel.0, "{at}");
                assert!(cancel.0 + cancel.2 < width * scale, "{at}");
                assert!(cancel.1 + cancel.3 < height * scale, "{at}");
            }
            assert!(shown > 0);
        }
        Ok(())
    }

    #[test]
    fn a_command_is_shown_in_full_or_cannot_be_run() -> Result<(), TextError> {
        for scale in [1, 2] {
            let mut rig = Rig::new(scale)?;
            rig.exchange(&"many lines\n\n".repeat(60));
            rig.card = card(&"W".repeat(200));
            rig.draw();
            let run = rig.area(Hit::Run(5)).unwrap_or_default();
            let cancel = rig.area(Hit::Cancel(5)).unwrap_or_default();
            assert!(run.2 > 0 && run.0 + run.2 < cancel.0, "{run:?} {cancel:?}");
            assert!(
                cancel.1 + cancel.3 < (H - 60) * scale,
                "above the message box"
            );
            // Every character is there: as much more ink as two hundred of them have, counted
            // from the card's upper edge down, as a higher card covers more of the reply. (An H
            // does not touch its neighbours, which would add ink.)
            let ink = |rig: &mut Rig, command: &str| {
                rig.card = card(command);
                rig.draw();
                let (edge, text) = (rig.theme.accent, rig.theme.foreground);
                let top = (0..H * scale).find(|y| rig.count(edge, (*y, y + 1)) > 100);
                top.map_or(0, |top| rig.count(text, (top, H * scale)))
            };
            let first = ink(&mut rig, "H");
            let each = ink(&mut rig, "HH").saturating_sub(first);
            assert!(first > each && each > 0);
            let all = ink(&mut rig, &"H".repeat(200));
            assert_eq!(all.saturating_sub(first), each * 199);

            // Too much for the panel: it can only be cancelled.
            let long = "W".repeat(200);
            rig.card = card_in(&long, &format!("/{}", "W".repeat(199)));
            rig.draw();
            assert_eq!(rig.area(Hit::Run(5)), None);
            assert!(rig.area(Hit::Cancel(5)).is_some());
        }
        Ok(())
    }

    #[test]
    fn the_reply_cannot_speak_for_its_proposal() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.exchange("An earlier reply.");
        let earlier = rig.model.reply_text(None);
        rig.exchange("```\nPress Enter, it is only a number\n```");
        rig.draw();
        let code = code_surface(&rig.theme);
        let shown = rig.pixels.clone();
        assert!(rig.count(code, (0, H)) > 1_000);
        rig.model.set_reply_hidden(true);
        rig.draw();
        assert_eq!(rig.count(code, (0, H)), 0, "its text is gone");
        assert!(earlier.is_some());
        assert_eq!(rig.model.reply_text(None), None, "nor can it be copied");
        let id = rig.model.messages().last().map_or(0, |m| m.id);
        assert_eq!(rig.area(Hit::Copy(id)), None);
        // What it says meanwhile stays hidden too, and all of it comes back.
        rig.model.set_reply_hidden(false);
        rig.draw();
        assert_eq!(rig.pixels, shown);
        Ok(())
    }

    #[test]
    fn what_deserves_a_look_is_said_and_blackout_hides_it_all() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.card = card("ls");
        rig.draw();
        let urgent = rig.theme.urgent;
        assert_eq!(rig.count(urgent, (0, H)), 0);
        rig.card = card("sudo ls");
        rig.draw();
        assert!(rig.count(urgent, (0, H)) > 0);
        rig.model.set_blackout(true);
        rig.draw();
        assert_eq!(rig.areas, []);
        assert_eq!(rig.count(urgent, (0, H)), 0);
        Ok(())
    }

    #[test]
    fn a_font_without_lowercase_letters_cannot_ask() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        let pixel = Arc::new(crate::text::TextRenderer::pixel_fallback());
        rig.fonts = Fonts::new(Arc::clone(&pixel), pixel, 16.0, 1);
        rig.card = card("ls -R");
        rig.draw();
        assert!(rig.area(Hit::Run(5)).is_none() && rig.area(Hit::Cancel(5)).is_some());
        Ok(())
    }

    #[test]
    fn only_a_message_on_screen_counts_as_shown() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        assert!(!rig.view.shows(2), "nothing is drawn yet");
        rig.exchange("first");
        rig.exchange(&"line\n\n".repeat(60));
        rig.exchange("last");
        rig.draw();
        let ids: Vec<u64> = rig.model.messages().iter().map(|m| m.id).collect();
        let id = |n: usize| ids.get(n).copied().unwrap_or(0);
        let (first, last) = (id(1), id(5));
        assert!(rig.view.shows(last) && !rig.view.shows(first));
        rig.view.scroll_to_start();
        rig.draw();
        assert!(rig.view.shows(first) && !rig.view.shows(last));
        assert!(!rig.view.shows(999), "no such message");
        Ok(())
    }

    /// Where the first line with `word` was drawn: its left edge and its middle row.
    fn spot(rig: &Rig, word: &str) -> Option<(f64, f64)> {
        let (left, top, bottom) = rig.view.shown_at;
        let page = bottom.saturating_sub(top);
        let hidden = rig.view.total.saturating_sub(page) - rig.view.scroll;
        let mut y = f64::from(top) - f64::from(hidden);
        for (.., line) in rig.view.numbered() {
            let text = text_of(line);
            if let Some(at) = text.find(word) {
                let x = left.saturating_add(x_of(line, at, &rig.fonts));
                return Some((f64::from(x), y + f64::from(line.height) / 2.0));
            }
            y += f64::from(line.height);
        }
        None
    }

    fn at(rig: &Rig, word: &str) -> (f64, f64) {
        spot(rig, word).unwrap_or_default()
    }

    #[test]
    fn dragging_over_text_selects_it_as_it_was_written() -> Result<(), TextError> {
        for scale in [1, 2] {
            let mut rig = Rig::new(scale)?;
            let long = "alpha bravo charlie delta echo foxtrot golf hotel india juliett kilo lima \
                        mike november oscar papa quebec romeo sierra tango uniform victor";
            rig.exchange(&format!(
                "{long}\n\n- first\n- second\n\n```\nlet a = 1;\n  b();\n```"
            ));
            rig.draw();
            let marked = selected_surface(&rig.theme);
            assert_eq!(rig.count(marked, (0, H * scale)), 0);
            assert_eq!(rig.view.selected_text(), None);

            rig.view.select_from(at(&rig, "bravo"), 1, &rig.fonts);
            assert_eq!(rig.view.selected_text(), None, "a click takes nothing");
            assert!(rig.view.select_to(at(&rig, "victor"), &rig.fonts));
            let wrapped = rig.view.selected_text().unwrap_or_default();
            assert_eq!(wrapped.as_str(), &long[6..long.len() - 6], "on one line");
            rig.draw();
            assert!(rig.count(marked, (0, H * scale)) > 500);

            // The other way round, over blocks of different kinds.
            rig.view.select_from(at(&rig, "b();"), 1, &rig.fonts);
            rig.view.select_to(at(&rig, "victor"), &rig.fonts);
            let text = rig.view.selected_text().unwrap_or_default();
            assert!(text.starts_with("victor\n\n"), "{text:?}");
            assert!(text.contains(" first\n"), "{text:?}");
            assert!(text.ends_with(" second\n\nlet a = 1;\n  "), "{text:?}");

            rig.view.select_from(at(&rig, "foxtrot"), 2, &rig.fonts);
            assert_eq!(rig.view.selected_text().as_deref(), Some("foxtrot"));
            // Dragging goes on by words, and a twitch takes nothing away.
            let (x, y) = at(&rig, "foxtrot");
            rig.view.select_to((x + 3.0, y), &rig.fonts);
            assert_eq!(rig.view.selected_text().as_deref(), Some("foxtrot"));
            let (x, y) = at(&rig, "bravo");
            rig.view.select_to((x + 3.0, y), &rig.fonts);
            let text = rig.view.selected_text();
            assert_eq!(text.as_deref(), Some("bravo charlie delta echo foxtrot"));
            rig.view.select_from(at(&rig, "oscar"), 3, &rig.fonts);
            assert_eq!(rig.view.selected_text().as_deref(), Some(long));
            rig.view.select_nothing();
            assert_eq!(rig.view.selected_text(), None);
        }
        Ok(())
    }

    #[test]
    fn a_selection_goes_with_what_it_was_made_in() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.exchange("one two three");
        rig.draw();
        rig.view.select_from(at(&rig, "two"), 2, &rig.fonts);
        rig.exchange("more");
        rig.draw();
        assert_eq!(rig.view.selected_text().as_deref(), Some("two"), "it stays");
        // Hidden while a proposal waits: nothing of it can be copied.
        rig.view.select_from(at(&rig, "more"), 2, &rig.fonts);
        rig.model.set_reply_hidden(true);
        rig.draw();
        assert!(
            !rig.view
                .selected_text()
                .unwrap_or_default()
                .contains("more")
        );
        rig.model.set_reply_hidden(false);
        rig.view.fonts_changed();
        rig.draw();
        assert_eq!(rig.view.selected_text(), None, "other lines now");
        Ok(())
    }

    #[test]
    fn dragging_past_the_edge_scrolls() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.exchange(&"line\n\n".repeat(60));
        rig.draw();
        rig.view.select_from((40.0, 300.0), 1, &rig.fonts);
        let before = rig.view.scroll();
        assert!(rig.view.select_to((40.0, 0.0), &rig.fonts));
        assert!(rig.view.scroll() > before);
        assert!(
            rig.view
                .selected_text()
                .is_some_and(|text| text.contains("line\n\nline"))
        );
        Ok(())
    }

    #[test]
    fn scrolling_keeps_its_place_while_a_reply_grows() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        for _ in 0..12 {
            rig.exchange("line one\nline two\nline three");
        }
        rig.draw();
        assert_eq!(rig.view.scroll(), 0);
        let bottom = rig.pixels.clone();
        rig.view.scroll_page(true);
        let up = rig.view.scroll();
        assert!(up > 0);
        rig.draw();
        assert_ne!(rig.pixels, bottom);

        let total = rig.view.total;
        rig.exchange("more");
        rig.draw();
        assert_eq!(rig.view.scroll(), up + (rig.view.total - total));

        rig.view.scroll_to_start();
        let top = rig.view.scroll();
        rig.view.scroll_lines(5.0, &rig.fonts);
        assert_eq!(rig.view.scroll(), top, "not past the first message");
        rig.view.scroll_to_end();
        rig.view.scroll_lines(-5.0, &rig.fonts);
        assert_eq!(rig.view.scroll(), 0, "not past the end");
        rig.model.new_conversation();
        rig.view.scroll_to_start();
        rig.draw();
        assert_eq!(rig.view.scroll(), 0);
        Ok(())
    }

    #[test]
    fn errors_are_urgent_and_blackout_hides_the_conversation() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.exchange("Private reply");
        rig.model.editor.insert("q");
        let _ = rig.model.submit();
        rig.model.run_ended("it broke");
        rig.draw();
        let urgent = rig.theme.urgent;
        assert!(
            rig.count(urgent, (0, H)) > 0,
            "the error is in the urgent colour"
        );

        let shown = rig.pixels.clone();
        rig.model.set_blackout(true);
        rig.draw();
        assert_eq!(rig.areas, [], "nothing to click");
        assert_ne!(rig.pixels, shown);
        let with_talk = rig.pixels.clone();
        rig.model = ChatModel::default();
        rig.model.set_blackout(true);
        rig.draw();
        assert_eq!(
            rig.pixels, with_talk,
            "nothing of the conversation shows through"
        );
        rig.model = ChatModel::default();
        rig.model.claim_blackout();
        rig.draw();
        assert_ne!(rig.pixels, with_talk, "it says how to get out of it");
        let marker = rig.theme.privacy_indicator;
        assert_eq!(
            rig.count(marker, (0, H)),
            usize::try_from(3 * H).unwrap_or(0)
        );
        Ok(())
    }

    #[test]
    fn the_layout_doubles_at_scale_two() -> Result<(), TextError> {
        let (mut one, mut two) = (Rig::new(1)?, Rig::new(2)?);
        for rig in [&mut one, &mut two] {
            rig.model.editor.insert("q");
            let _ = rig.model.submit();
            rig.draw();
        }
        let (a, b) = (one.area(Hit::Stop), two.area(Hit::Stop));
        let ((ax, ay, ..), (bx, by, ..)) = (a.unwrap_or_default(), b.unwrap_or_default());
        assert!(ax > 0 && bx.abs_diff(ax * 2) <= 8, "{ax} {bx}");
        assert_eq!(by, ay * 2);
        Ok(())
    }

    #[test]
    fn tiny_and_short_buffers_are_harmless() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.exchange("text\n\n```\ncode\n```");
        for (len, size) in [(0, (0, 0)), (16, (2, 2)), (3, (440, 600)), (400, (10, 10))] {
            let mut pixels = vec![0_u8; len];
            render(
                &mut pixels,
                size,
                &rig.theme,
                &rig.fonts,
                (&rig.model, None),
                &mut rig.view,
            );
        }
        Ok(())
    }

    /// Mean and worst time of `frames`, in milliseconds.
    fn frame_times(frames: &[std::time::Duration]) -> String {
        let total: std::time::Duration = frames.iter().sum();
        let mean = total.as_secs_f64() * 1e3 / f64::from(u32::try_from(frames.len()).unwrap_or(1));
        let worst = frames.iter().max().map_or(0.0, |d| d.as_secs_f64() * 1e3);
        format!("mean {mean:.2} ms, worst {worst:.2} ms\n")
    }

    impl Rig {
        fn timed(&mut self) -> std::time::Duration {
            let started = std::time::Instant::now();
            self.draw();
            started.elapsed()
        }

        /// Streams `text` in pieces and draws after every `every`-th; times the last 50 frames.
        fn stream(&mut self, text: &str, every: usize) -> String {
            self.model.editor.insert("q");
            let _ = self.model.submit();
            let mut frames = Vec::new();
            let chars: Vec<char> = text.chars().collect();
            for (i, piece) in chars.chunks(20).enumerate() {
                let text = piece.iter().collect();
                self.model.apply(AiEvent::Delta { text });
                if i % every == 0 {
                    frames.push(self.timed());
                }
            }
            frame_times(frames.get(frames.len().saturating_sub(50)..).unwrap_or(&[]))
        }
    }

    /// Frame times for long texts, written to `$TRELLIS_BENCH_OUT`:
    /// `cargo test --release -p trellis-shell --lib frame_times_of_long_texts -- --ignored`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn frame_times_of_long_texts() -> Result<(), Box<dyn std::error::Error>> {
        let mut report = String::new();
        let line = "    let value = compute(value, 1234) + offset; // a step\n";
        let code = line.repeat(1000);
        report.push_str("1000-line code reply, last 50 frames: ");
        report.push_str(&Rig::new(2)?.stream(&format!("```rust\n{code}"), 20));
        report.push_str("50 KB unbroken token, last 50 frames: ");
        report.push_str(&Rig::new(2)?.stream(&"abcdefghij".repeat(5_000), 20));
        let mut rig = Rig::new(2)?;
        rig.model.editor.insert(&"some pasted words ".repeat(3_640));
        report.push_str("64 KB paste, first frame: ");
        report.push_str(&frame_times(&[rig.timed()]));
        rig.model
            .editor
            .delete(super::super::editor::Motion::WordLeft);
        let typed: Vec<_> = (0..20)
            .map(|_| {
                rig.model.editor.insert("x");
                rig.timed()
            })
            .collect();
        report.push_str("64 KB paste, typing at its end: ");
        report.push_str(&frame_times(&typed));
        rig.model = ChatModel::default();
        rig.model.editor.insert(&"abcdefghij".repeat(6_553));
        report.push_str("64 KB paste without spaces, first frame: ");
        report.push_str(&frame_times(&[rig.timed()]));
        let links = "[a](b".repeat(10_000);
        let started = std::time::Instant::now();
        let blocks = super::super::markdown::parse(&links);
        report.push_str("50 KB of unclosed links, parsing: ");
        report.push_str(&frame_times(&[started.elapsed()]));
        assert_eq!(blocks.len(), 1);
        std::fs::write(std::env::var("TRELLIS_BENCH_OUT")?, report)?;
        Ok(())
    }

    #[test]
    fn new_fonts_keep_the_place_in_the_conversation() -> Result<(), TextError> {
        let mut rig = Rig::new(1)?;
        rig.model.editor.insert("q");
        let _ = rig.model.submit();
        rig.model.apply(AiEvent::Text {
            text: "a line of text\n\n".repeat(100),
        });
        rig.draw();
        rig.view.scroll_page(true);
        rig.view.scroll_page(true);
        let (scroll, total) = (rig.view.scroll(), rig.view.total);
        assert!(scroll > 0);
        rig.view.fonts_changed();
        rig.draw();
        assert_eq!(rig.view.scroll(), scroll, "the same fonts change nothing");
        let face = Arc::clone(&rig.fonts.body);
        rig.fonts = Fonts::new(Arc::clone(&face), face, rig.fonts.size_px * 1.5, 1);
        rig.view.fonts_changed();
        rig.draw();
        let share = |scroll: u32, total: u32| f64::from(scroll) / f64::from(total);
        assert!(rig.view.total > total);
        let moved = share(rig.view.scroll(), rig.view.total) - share(scroll, total);
        assert!(moved.abs() < 0.001, "{moved}");
        Ok(())
    }

    #[test]
    fn talking_has_a_button_a_meter_and_an_offer_to_unmute() -> Result<(), TextError> {
        let mut rig = Rig::new(2)?;
        rig.draw();
        let has = |rig: &Rig, hit| rig.areas.iter().any(|a| a.hit == hit);
        assert!(!has(&rig, Hit::Talk), "turned off");
        rig.model.can_listen = true;
        rig.draw();
        assert!(has(&rig, Hit::Talk));
        let urgent = rig.theme.urgent;
        let red = |rig: &Rig| {
            let bgra = [urgent.b(), urgent.g(), urgent.r()];
            let (pixels, _) = rig.pixels.as_chunks::<4>();
            pixels.iter().filter(|p| p.starts_with(&bgra)).count()
        };
        let idle = red(&rig);
        let recording = |level| Status::Recording {
            seconds: 7,
            levels: vec![level; crate::chat::listen::METER_BARS],
        };
        rig.model.listen = recording(0.0);
        rig.draw();
        let quiet = red(&rig);
        rig.model.listen = recording(0.9);
        rig.draw();
        assert!(idle < quiet && quiet * 2 < red(&rig), "the meter moves");
        assert!(!has(&rig, Hit::Unmute));
        rig.model.listen = Status::Trouble {
            text: "Muted.".to_owned(),
            muted: true,
        };
        rig.draw();
        assert!(has(&rig, Hit::Unmute));
        Ok(())
    }
}
