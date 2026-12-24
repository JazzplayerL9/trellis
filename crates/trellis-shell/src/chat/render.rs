//! Drawing the chat panel into a `wl_shm` buffer.
//!
//! From top to bottom: a header (title, Stop and New), the conversation, the message box, and
//! a line of key hints or the current notice. Only the lines on screen are drawn, and laid-out
//! messages are cached by id and revision, so a long conversation costs no more than a short
//! one. [`View`] keeps the scroll position; [`render`] returns where the buttons are.

use std::rc::Rc;

use egui::Color32;

use super::layout::{Fill, Fonts, Line, Tone, input_lines, message_lines};
use super::model::{BLACKOUT_TEXT, Body, ChatModel, Message, Phase, Reply, ReplyState};
use crate::canvas::Canvas;
use crate::theme::ResolvedTheme;

/// Most lines the message box grows to before it scrolls.
pub const MAX_INPUT_LINES: usize = 8;

/// Something that can be clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// Start a new conversation.
    New,
    /// Stop the running reply.
    Stop,
    /// Copy the reply with this message id.
    Copy(u64),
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
#[derive(Debug, Clone)]
struct Laid {
    id: u64,
    revision: u64,
    lines: Rc<Vec<Line>>,
    height: u32,
}

/// What the panel remembers between frames.
#[derive(Debug, Default)]
pub struct View {
    laid: Vec<Laid>,
    /// Column width, scale and text size the cache was made for.
    laid_for: (u32, u32, u32),
    /// Distance from the end of the conversation, in buffer pixels; 0 follows new text.
    scroll: u32,
    total: u32,
    page: u32,
}

impl View {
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

    /// Lays out what changed, and keeps the text in view where it is if the user scrolled up.
    fn update(&mut self, messages: &[Message], width: u32, page: u32, fonts: &Fonts) {
        let key = (width, fonts.scale, fonts.size_px.to_bits());
        if self.laid_for != key {
            self.laid.clear();
            self.laid_for = key;
            self.scroll = 0;
        }
        let mut old = std::mem::take(&mut self.laid).into_iter().peekable();
        for message in messages {
            // Ids only grow, so both lists are sorted by id.
            while old.next_if(|l| l.id < message.id).is_some() {}
            let laid = old
                .next_if(|l| l.id == message.id)
                .filter(|l| l.revision == message.revision)
                .unwrap_or_else(|| {
                    let lines = message_lines(message, width, fonts);
                    Laid {
                        id: message.id,
                        revision: message.revision,
                        height: lines
                            .iter()
                            .fold(0, |sum: u32, l| sum.saturating_add(l.height)),
                        lines: Rc::new(lines),
                    }
                });
            self.laid.push(laid);
        }
        let total = self
            .laid
            .iter()
            .fold(0, |sum: u32, l| sum.saturating_add(l.height));
        if self.scroll > 0 {
            self.scroll = self.scroll.saturating_add(total).saturating_sub(self.total);
        }
        (self.total, self.page) = (total, page);
        self.scroll = self.scroll.min(total.saturating_sub(page));
    }
}

/// A frame being drawn.
struct Painter<'p, 'c> {
    canvas: Canvas<'c>,
    theme: &'p ResolvedTheme,
    fonts: &'p Fonts,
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
    fn text(&mut self, x: u32, top: u32, text: &str, code: bool, color: Color32) -> u32 {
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
    fn button(&mut self, right: u32, top: u32, label: &str, color: Color32, hit: Hit) -> u32 {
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

    fn rounded(&mut self, (x, y, w, h): (u32, u32, u32, u32), radius: u32, color: Color32) {
        #[allow(clippy::cast_precision_loss)]
        let radius = self.fonts.px(radius) as f32;
        self.canvas.fill_rounded_rect(x, y, w, h, radius, color);
    }

    /// A line whose top is `y` (possibly above the canvas), in the column starting at `left`.
    fn line(&mut self, left: u32, y: i64, line: &Line) {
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
    let theme = p.theme;
    for laid in &view.laid {
        if y >= i64::from(bottom) {
            break;
        }
        if y + i64::from(laid.height) <= i64::from(top) {
            y += i64::from(laid.height);
            continue;
        }
        let mut line_y = y;
        // Backgrounds first: one rounded box per run of lines with the same fill.
        for run in laid.lines.chunk_by(|a, b| a.fill == b.fill) {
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
        for line in laid.lines.iter() {
            let below = y + i64::from(line.height);
            if below > i64::from(top) && y < i64::from(bottom) {
                p.line(left, y, line);
                if line.copy
                    && let Ok(row) = u32::try_from(y)
                    && row >= top
                    && below <= i64::from(bottom)
                {
                    paint_copy(p, left.saturating_add(width), row, line.height, laid.id);
                }
            }
            y = below;
        }
    }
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
fn code_surface(theme: &ResolvedTheme) -> Color32 {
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

/// Draws the header and returns its height.
fn paint_header(p: &mut Painter<'_, '_>, model: &ChatModel, width: u32) -> u32 {
    let pad = p.fonts.px(14);
    let row = p.fonts.line_height();
    let height = row.saturating_add(p.fonts.px(22));
    let theme = p.theme;
    p.canvas.fill_rect(0, 0, width, height, theme.background);
    let text_top = p.fonts.px(11);
    let button_top = p.fonts.px(8);
    p.text(pad, text_top, "Trellis", false, theme.foreground);
    if !model.blackout() {
        let mut right = width.saturating_sub(pad);
        if !model.messages().is_empty() {
            right = p
                .button(right, button_top, "New", theme.muted, Hit::New)
                .saturating_sub(p.fonts.px(8));
        }
        if is_answering(model) {
            p.button(right, button_top, "Stop", theme.urgent, Hit::Stop);
        }
    }
    let rule = height.saturating_sub(p.fonts.px(1));
    p.canvas
        .fill_rect(0, rule, width, p.fonts.px(1), theme.panel_surface());
    height
}

/// Draws the message box and the footer, and returns where they start.
fn paint_input(p: &mut Painter<'_, '_>, model: &ChatModel, width: u32, height: u32) -> u32 {
    let theme = p.theme;
    let pad = p.fonts.px(14);
    let inner = p.fonts.px(9);
    let row = p.fonts.line_height();
    let box_w = width.saturating_sub(pad.saturating_mul(2));
    let text_w = box_w.saturating_sub(inner.saturating_mul(2) + p.fonts.px(2));
    let text = model.editor.text();
    let input = input_lines(text, model.editor.cursor(), text_w, p.fonts);
    let rows = input.lines.len().clamp(1, MAX_INPUT_LINES);
    // Keep the cursor's line in view.
    let first = (input.cursor_line + 1).saturating_sub(rows);
    let rows_u32 = u32::try_from(rows).unwrap_or(1);
    let box_h = row
        .saturating_mul(rows_u32)
        .saturating_add(inner.saturating_mul(2));
    let footer_top = height.saturating_sub(row.saturating_add(p.fonts.px(8)));
    let box_top = footer_top.saturating_sub(box_h.saturating_add(p.fonts.px(6)));
    let start = box_top.saturating_sub(p.fonts.px(8));
    p.canvas.fill_rect(
        0,
        start,
        width,
        height.saturating_sub(start),
        theme.background,
    );
    p.rounded((pad, box_top, box_w, box_h), 8, theme.panel_surface());
    let x = pad.saturating_add(inner);
    let line_top = |i: usize| {
        box_top
            .saturating_add(inner)
            .saturating_add(row.saturating_mul(u32::try_from(i).unwrap_or(0)))
    };
    if text.is_empty() {
        let after_cursor = x.saturating_add(p.fonts.px(4));
        p.text(
            after_cursor,
            line_top(0),
            "Ask anything\u{2026}",
            false,
            theme.muted,
        );
    }
    for (i, line) in input.lines.iter().skip(first).take(rows).enumerate() {
        p.text(x, line_top(i), line, false, theme.foreground);
    }
    p.canvas.fill_rect(
        x.saturating_add(input.cursor_x),
        line_top(input.cursor_line.saturating_sub(first)),
        p.fonts.px(2),
        row,
        theme.accent,
    );
    let (hint, color) = model.notice().map_or_else(
        || {
            let hint = if model.phase() == Phase::Idle {
                "Enter sends \u{b7} Shift+Enter new line \u{b7} Esc closes"
            } else {
                "Ctrl+. stops \u{b7} Esc closes, the reply goes on"
            };
            (hint, theme.muted)
        },
        |notice| (notice, theme.accent),
    );
    let hint = p.fonts.body.ellipsize(hint, p.fonts.size_px, box_w);
    p.text(pad, footer_top, &hint, false, color);
    start
}

/// Draws the whole panel into `pixels` (`width × height` buffer pixels, `Argb8888`) and returns
/// its clickable areas.
pub fn render(
    pixels: &mut [u8],
    (width, height): (u32, u32),
    theme: &ResolvedTheme,
    fonts: &Fonts,
    model: &ChatModel,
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
        // The conversation may be about what the user is hiding, so it is not shown either.
        let top = paint_header(&mut p, model, width).saturating_add(fonts.px(20));
        let text = Message {
            id: 0,
            revision: 0,
            body: Body::User(format!("{BLACKOUT_TEXT}\nSuper+Shift+P turns it off.")),
        };
        let mut y = i64::from(top);
        let lines = message_lines(&text, column, fonts);
        for line in &lines {
            p.line(pad, y, line);
            y += i64::from(line.height);
        }
        p.canvas
            .fill_rect(0, 0, fonts.px(3), height, theme.privacy_indicator);
        return Vec::new();
    }
    // The page between header and message box is needed before the conversation is drawn, and
    // both are drawn over it to cover lines cut by their edges: lay out first, paint after.
    let header = paint_header(&mut p, model, width);
    let input_top = paint_input(&mut p, model, width, height);
    p.areas.clear();
    let (top, bottom) = (header.saturating_add(fonts.px(8)), input_top);
    view.update(model.messages(), column, bottom.saturating_sub(top), fonts);
    p.canvas.fill_rect(
        0,
        header,
        width,
        input_top.saturating_sub(header),
        theme.background,
    );
    if model.messages().is_empty() {
        let hint = if model.is_fresh() {
            "New conversation."
        } else {
            "Ask about what you are doing. The conversation continues from last time."
        };
        for (i, line) in hint_lines(hint, column, fonts).iter().enumerate() {
            let row = fonts
                .line_height()
                .saturating_mul(u32::try_from(i).unwrap_or(0));
            p.text(pad, top.saturating_add(row), line, false, theme.muted);
        }
    }
    paint_conversation(&mut p, view, (pad, column), (top, bottom));
    let copies = std::mem::take(&mut p.areas);
    paint_header(&mut p, model, width);
    paint_input(&mut p, model, width, height);
    p.canvas
        .fill_rect(0, 0, fonts.px(1), height, theme.panel_surface());
    // Buttons drawn over the conversation win.
    p.areas.extend(copies);
    p.areas
}

fn hint_lines(hint: &str, width: u32, fonts: &Fonts) -> Vec<String> {
    input_lines(hint, 0, width, fonts).lines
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
            })
        }

        fn draw(&mut self) {
            let (w, h) = (W * self.scale, H * self.scale);
            self.pixels = vec![0; usize::try_from(w * h * 4).unwrap_or(0)];
            self.areas = render(
                &mut self.pixels,
                (w, h),
                &self.theme,
                &self.fonts,
                &self.model,
                &mut self.view,
            );
        }

        /// Asks "q" and answers it with `reply`.
        fn exchange(&mut self, reply: &str) {
            self.model.editor.insert("q");
            let _ = self.model.submit();
            self.model.apply(AiEvent::Done {
                provider: AiProvider::Claude,
                result: reply.to_owned(),
                cost_usd: None,
            });
            self.model.run_ended("");
        }

        /// Pixels of `color` in rows `from..to`.
        fn count(&mut self, color: Color32, (from, to): (u32, u32)) -> usize {
            let w = W * self.scale;
            let canvas = Canvas::new(&mut self.pixels, w, H * self.scale);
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
        assert_eq!(rig.count(accent, (0, H)), row * 2, "only the 2 px cursor");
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
            assert!(rig.count(accent, (100, H)) > 0, "cursor with {lines} lines");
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
                &rig.model,
                &mut rig.view,
            );
        }
        Ok(())
    }
}
